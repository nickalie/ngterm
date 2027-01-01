"""Companion sessions: a session created under a parent, nested after it in the parent's workspace, folded with it and
moved with it. The module shares one instance, so every test builds the group it needs in a workspace of its own; the
parent's respawn also runs on an instance of its own under Live sessions."""

import itertools
import os
import shlex
import shutil
import sys

import pytest
from agterm_conformance.match import (
    WINDOWS,
    active_session_id,
    assert_absent,
    assert_error,
    assert_ok,
    assert_subset,
    find_session,
    program_argv,
    session_ids,
)
from agterm_conformance.command_line import CommandLines, login_shell_print
from agterm_conformance.plugin import Ctl
from agterm_conformance.wait import wait_until

UNKNOWN = "zzz"
PLACEMENT = "a companion takes no workspace or placement: it lands under its parent"
MOVE_REFUSED = (
    "a companion moves only among its siblings; use --parent to move it under another session"
    ", or --top-level to make it a top-level session"
)

LIVE = pytest.mark.requires(
    "live-sessions", reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell"
)
LIVE_IN_ANY_SHELL = pytest.mark.requires(
    "live-sessions",
    "live-any-shell",
    any=True,
    reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
)
_markers = itertools.count(1)

pytestmark = pytest.mark.since("0.39.1")


def _workspace(ctl, sessions=1):
    wid = assert_ok(ctl.request("workspace.new"))["id"]
    return wid, [assert_ok(ctl.request("session.new", workspace=wid, cwd="/tmp"))["id"] for _ in range(sessions)]


def _recent_id(ctl, sid):
    """The newest Recent Closed entry that restores `sid` first: the one a close of it just wrote."""
    return next(item["id"] for item in assert_ok(ctl.request("recent.list"))["recent"] if item["sessionIDs"][:1] == [sid])


def _companion(ctl, parent, **args):
    return assert_ok(ctl.request("session.companion.new", parent, noSelect=True, **args))["id"]


@pytest.mark.covers("session.companion.new", "field:result.parent", "field:tree.session.parent")
def test_a_companion_lands_under_its_parent_and_reads_back_its_parent(ctl):
    wid, (parent, after) = _workspace(ctl, sessions=2)
    created = assert_ok(ctl.request("session.companion.new", parent, name="logs", noSelect=True))
    first = created["id"]
    assert created["parent"] == parent
    # a companion target means its parent, and a new companion goes after the group's last one
    second = _companion(ctl, first)
    tree = ctl.tree()
    assert session_ids(tree, wid) == [parent, first, second, after]
    assert_subset(find_session(tree, first), {"name": "logs", "parent": parent, "active": False})
    assert find_session(tree, second)["parent"] == parent
    # with no --cwd a companion starts in its parent's directory
    assert find_session(tree, second)["cwd"] == find_session(tree, parent)["cwd"]
    assert_absent(find_session(tree, parent), "parent", "collapsed", "content")
    assert_absent(find_session(tree, first), "collapsed", "content")
    # a top-level session inserted inside the group lands after it
    inserted = assert_ok(ctl.request("session.new", after=first, noSelect=True))["id"]
    assert session_ids(ctl.tree(), wid) == [parent, first, second, inserted, after]
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("session.companion.new")
def test_companion_new_refusals(ctl):
    wid, (parent,) = _workspace(ctl)
    for placement in ({"workspace": wid}, {"workspaceName": "w"}, {"createWorkspace": True}, {"after": parent}):
        # the placement refusal comes before the --wait and target checks
        assert_error(ctl.request("session.companion.new", UNKNOWN, wait=True, **placement), PLACEMENT)
    assert_error(ctl.request("session.companion.new", parent, wait=True), "--wait requires --command")
    assert_error(ctl.request("session.companion.new", UNKNOWN), f"no such session: {UNKNOWN}")
    assert session_ids(ctl.tree(), wid) == [parent]
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("session.collapse", "session.expand", "field:tree.session.collapsed")
def test_collapse_and_expand_fold_a_parent(ctl):
    wid, (parent, lone) = _workspace(ctl, sessions=2)
    child = _companion(ctl, parent)
    assert assert_ok(ctl.request("session.collapse", parent))["id"] == parent
    assert find_session(ctl.tree(), parent)["collapsed"] is True
    # an unchanged value still answers ok
    assert assert_ok(ctl.request("session.collapse", parent))["id"] == parent
    assert_absent(find_session(ctl.tree(), child), "collapsed")
    assert assert_ok(ctl.request("session.expand", parent))["id"] == parent
    assert_absent(find_session(ctl.tree(), parent), "collapsed")
    for cmd in ("session.collapse", "session.expand"):
        assert_error(ctl.request(cmd, lone), "session has no companions")
        assert_error(ctl.request(cmd, child), "session has no companions")
    # a fold outlives the last companion, but nothing folded is left to report
    assert_ok(ctl.request("session.collapse", parent))
    assert_ok(ctl.request("session.close", child))
    assert_absent(find_session(ctl.tree(), parent), "collapsed")
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("session.move")
def test_a_companion_moves_only_among_its_siblings(ctl):
    wid, (parent, after) = _workspace(ctl, sessions=2)
    first, second = _companion(ctl, parent), _companion(ctl, parent)
    other, () = _workspace(ctl, sessions=0)

    assert assert_ok(ctl.request("session.move", second, to="up"))["id"] == second
    assert session_ids(ctl.tree(), wid) == [parent, second, first, after]
    assert_ok(ctl.request("session.move", second, after=first))
    assert session_ids(ctl.tree(), wid) == [parent, first, second, after]
    # a top-level session steps over a whole group
    assert_ok(ctl.request("session.move", after, to="up"))
    assert session_ids(ctl.tree(), wid) == [after, parent, first, second]

    assert_error(ctl.request("session.move", first, workspace=other), MOVE_REFUSED)
    assert_error(ctl.request("session.move", first, workspace=other, targets=[first, second]), MOVE_REFUSED)
    assert_error(ctl.request("session.move", first, before=after), MOVE_REFUSED)
    assert_error(ctl.request("session.move", first, before=parent, targets=[first, second]), MOVE_REFUSED)
    # a batch dropped back where it is moves nothing, which is no refusal
    assert assert_ok(ctl.request("session.move", first, after=second, targets=[first, second]))["affected"] == 0
    assert session_ids(ctl.tree(), wid) == [after, parent, first, second]
    # an ordinary no-op stays ok
    assert assert_ok(ctl.request("session.move", workspace=wid, targets=[after, parent]))["affected"] == 0

    # a parent carries its group
    assert assert_ok(ctl.request("session.move", parent, workspace=other))["id"] == parent
    tree = ctl.tree()
    assert session_ids(tree, wid) == [after]
    assert session_ids(tree, other) == [parent, first, second]
    assert find_session(tree, first)["parent"] == parent
    for workspace in (wid, other):
        assert_ok(ctl.request("workspace.delete", workspace))


@pytest.mark.covers("session.companion.new", "event:session.created")
def test_a_companion_created_event_names_its_parent(ctl):
    wid, (parent,) = _workspace(ctl)
    cursor = ctl.events_baseline()
    child = _companion(ctl, parent, name="side")
    ctl.wait_event(cursor, "session.created", {"session": child, "payload": {"name": "side", "parent": parent}})
    top = assert_ok(ctl.request("session.new", workspace=wid, noSelect=True))["id"]
    created = ctl.wait_event(cursor, "session.created", {"session": top})
    assert_absent(created["payload"], "parent")
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("session.close", "field:result.closed", "event:session.closed")
def test_closing_a_parent_closes_its_group(ctl):
    wid, (parent, after) = _workspace(ctl, sessions=2)
    first, second, third = _companion(ctl, parent), _companion(ctl, parent), _companion(ctl, parent)
    # closing a companion closes only it, with the bare receipt
    receipt = assert_ok(ctl.request("session.close", third))
    assert receipt == {"id": third, "closed": [third], "recentID": _recent_id(ctl, third)}
    assert session_ids(ctl.tree(), wid) == [parent, first, second, after]

    cursor = ctl.events_baseline()
    receipt = assert_ok(ctl.request("session.close", parent))
    assert receipt == {"id": parent, "affected": 3, "closed": [parent, first, second], "recentID": _recent_id(ctl, parent)}
    assert session_ids(ctl.tree(), wid) == [after]
    # each member announces its own close, the companions last first, then the parent
    read = ctl.request("events.read", run=cursor.run, after=str(cursor.after), kinds=["session.closed"])
    group = {parent, first, second}
    closed = [event["session"] for event in assert_ok(read)["events"]["items"] if event.get("session") in group]
    assert closed == [second, first, parent]

    # a batch naming a companion beside its parent counts each session once
    first, second = _companion(ctl, after), _companion(ctl, after)
    other = assert_ok(ctl.request("session.new", workspace=wid, noSelect=True))["id"]
    batch = assert_ok(ctl.request("session.close", targets=[after, first, other]))
    assert (batch["affected"], batch["closed"]) == (4, [after, first, second, other])
    assert session_ids(ctl.tree(), wid) == []
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.fixture
def shells(request, ctl, adapter):
    """The module's instance for `plain`; for `live`, an instance of its own with Live sessions on."""
    if request.param == "plain":
        yield ctl
        return
    instance = adapter.launch(settings={"restoreMode": "live"})
    try:
        live = Ctl(instance)
        assert assert_ok(live.request("restore.mode"))["restore"]["active"] == "live"
        yield live
    finally:
        adapter.stop(instance)


def _left_pane_id(ctl, sid):
    return next(s for s in find_session(ctl.tree(), sid)["surfaces"] if s["kind"] == "left")["paneID"]


def _prints(ctl, sid, **pane):
    """Types a marker line into `sid` (its `pane=` one) until its shell prints it: between an exit and the fresh shell
    the pane has no terminal to type into, and a line typed into the exiting one is lost with it."""
    marker = f"CMARK{next(_markers)}"
    # on Windows a plain pane runs the harness's POSIX shell, and a Live one the login shell
    live = assert_ok(ctl.request("restore.mode"))["restore"]["active"] == "live"
    line = login_shell_print(marker, powershell=WINDOWS and live)

    def printed():
        typed = ctl.request("session.type", sid, text=line, **pane)
        if not typed.ok:
            return False
        try:
            return ctl.wait_text(sid, rf"(?m)^{marker}$", timeout=1, **pane)
        except AssertionError:
            return False

    wait_until(printed)


def _interrupts(ctl, sid):
    """Types Ctrl-C into `sid` until `sleep` leaves its foreground. The foreground names a program from the moment its
    process exists, and on Windows MSYS's `sleep` loses a Ctrl-C that arrives in its first few hundred milliseconds,
    before its runtime handles one."""

    def interrupted():
        assert_ok(ctl.request("session.type", sid, text="\x03"))
        ctl.wait_tree(lambda tree: (find_session(tree, sid).get("foreground") or [])[:1] != ["sleep"], timeout=2)
        return True

    wait_until(interrupted)


# Seen on the reference, cause not established: the shell a Live command parent restarts as can read nothing for
# 10 s, the pane only echoing the lines typed into it.
RESTARTED_SHELL_STALLS = pytest.mark.upstream_bug(
    "live-restarted-shell-reads-no-input",
    reason="a Live command parent's restarted shell only echoes typed lines without a prompt or output for 10 s; "
    "cause unknown, observed in reference-macos 42515259661 and 42524091626 "
    "(conformance/README.md > Reference observations)",
)


@pytest.mark.parametrize("shells", ["plain", pytest.param("live", marks=LIVE_IN_ANY_SHELL)], indirect=True)
@pytest.mark.covers("session.companion.new")
def test_a_parent_whose_shell_exits_restarts_it(shells):
    """A parent whose last pane exits while it has companions restarts a plain login shell in place, keeping its pane."""
    ctl = shells
    wid, (parent,) = _workspace(ctl)
    _companion(ctl, parent)
    ctl.wait_mounted(parent, "left")
    pane = _left_pane_id(ctl, parent)
    _prints(ctl, parent)
    assert_ok(ctl.request("session.type", parent, text="exit\n"))
    _prints(ctl, parent)
    assert parent in session_ids(ctl.tree(), wid)
    assert _left_pane_id(ctl, parent) == pane
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.parametrize(
    "shells", ["plain", pytest.param("live", marks=[LIVE, RESTARTED_SHELL_STALLS])], indirect=True
)
@pytest.mark.covers("session.companion.new")
def test_a_command_parent_whose_command_exits_restarts_as_a_shell(shells):
    """A command parent restarts as a shell, not its command (#840)."""
    ctl = shells
    wid = assert_ok(ctl.request("workspace.new"))["id"]
    command = assert_ok(ctl.request("session.new", workspace=wid, cwd="/tmp", command="sleep 600", noSelect=True))["id"]
    _companion(ctl, command)
    ctl.wait_tree(lambda tree: (find_session(tree, command).get("foreground") or [])[:1] == ["sleep"])
    _interrupts(ctl, command)
    _prints(ctl, command)
    node = find_session(ctl.tree(), command)
    assert (node.get("foreground") or [])[:1] != ["sleep"], node
    assert_ok(ctl.request("workspace.delete", wid))


# -- page companions

_pages = itertools.count(1)
PAGE_FULL_SIZE = "a page companion is full size: it takes no --pane, --size-percent, --width or --height"


def _page_file(ctl):
    """A static page in a folder of its own under the instance's root: `(path, title)`."""
    number = next(_pages)
    folder = ctl.instance.root / f"companion-pages-{number}"
    folder.mkdir()
    path = folder / f"page-{number}.html"
    path.write_text(f"<!doctype html><title>Companion {number}</title><body><p>companion page</p></body>")
    return path, f"Companion {number}"


def _loaded(ctl, row, title=None):
    """The tree once row `row`'s page loaded (titled `title` when given)."""

    def loaded(tree):
        pages = find_session(tree, row).get("htmlOverlays") or []
        return any(page["state"] == "loaded" and title in (None, page.get("title")) for page in pages)

    return ctl.wait_tree(loaded)


def _page_companion(ctl, parent, **args):
    """A page companion of `parent` showing a fresh page, loaded: `(row id, page id, page path)`."""
    path, title = _page_file(ctl)
    result = assert_ok(ctl.request("session.companion.page", parent, html=str(path), **args))
    _loaded(ctl, result["id"], title)
    return result["id"], result["pageID"], path


@pytest.mark.covers(
    "session.companion.page",
    "field:result.pageID",
    "field:result.parent",
    "field:tree.session.content",
    "field:tree.session.htmlOverlays",
)
def test_page_companion_opens_a_page_row_with_no_shell_under_its_parent(ctl):
    wid, (parent, after) = _workspace(ctl, sessions=2)
    path, _ = _page_file(ctl)
    created = assert_ok(ctl.request("session.companion.page", parent, html=str(path), color="#102030"))
    page = created["id"]
    assert created["parent"] == parent and created["pageID"]

    tree = _loaded(ctl, page)
    assert session_ids(tree, wid) == [parent, page, after]
    node = find_session(tree, page)
    # named for its page, where its parent stands, with no terminal ever created under it
    assert_subset(node, {"content": "page", "parent": parent, "name": path.name, "realized": False, "overlay": True})
    assert node["cwd"] == find_session(tree, parent)["cwd"]
    (shown,) = node["htmlOverlays"]
    assert_subset(shown, {"id": created["pageID"], "file": str(path)})
    assert_absent(shown, "pane")
    assert_absent(node, "overlaySizePercent")
    # the parent's own slot stays free, and the page opened in the background
    assert find_session(tree, parent)["overlay"] is False
    assert node["active"] is False
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("session.companion.page")
def test_page_companion_refusals(ctl):
    wid, (parent,) = _workspace(ctl)
    html = str(_page_file(ctl)[0])
    for args in ({"pane": "right"}, {"sizePercent": 50}, {"width": 300}, {"height": 300}):
        assert_error(ctl.request("session.companion.page", parent, html=html, **args), PAGE_FULL_SIZE)
    assert_error(ctl.request("session.companion.page", parent, command="top"),
                 "a page companion needs --html, --url or --markdown")
    assert_error(ctl.request("session.companion.page", parent), "session.overlay.open requires a command")
    assert_error(ctl.request("session.companion.page", parent, html=html, color="red"), "invalid color: red (#rrggbb)")
    assert_error(
        ctl.request("session.companion.page", parent, html=html, wait=True),
        "session.overlay.open: --wait cannot be combined with --html",
    )
    assert_error(ctl.request("session.companion.page", UNKNOWN, html=html), f"no such session: {UNKNOWN}")
    assert session_ids(ctl.tree(), wid) == [parent]
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("session.companion.page", "session.type", "session.split", "session.rename")
def test_a_page_companion_refuses_terminal_commands(ctl):
    wid, (parent,) = _workspace(ctl)
    page, _, _ = _page_companion(ctl, parent)
    for cmd, args in (
        ("session.type", {"text": "ls\n"}),
        ("session.split", {}),
        ("session.scratch", {}),
        ("session.hud.open", {"text": "hi"}),
        ("session.overlay.open", {"command": "top"}),
        ("session.overlay.resize", {"sizePercent": 50}),
    ):
        assert_error(ctl.request(cmd, page, **args), f"{cmd}: not available on a page session")
    # the parent takes them as before, and the page row is renamed like any row
    assert_ok(ctl.request("session.type", parent, text="true\n"))
    assert_ok(ctl.request("session.rename", page, name="notes"))
    assert find_session(ctl.tree(), page)["name"] == "notes"
    # a page is never hidden: showing it is already done, hiding it has nothing to hide
    assert_ok(ctl.request("session.overlay.show", page))
    assert_error(ctl.request("session.overlay.hide", page), "no overlay")
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("session.companion.page", "session.overlay.close", "field:result.pageOutcome")
def test_closing_the_page_closes_its_row(ctl):
    wid, (parent,) = _workspace(ctl)
    page, page_id, _ = _page_companion(ctl, parent)
    assert assert_ok(ctl.request("session.overlay.close", page))["id"] == page
    ctl.wait_tree(lambda tree: page not in session_ids(tree, wid))
    assert session_ids(ctl.tree(), wid) == [parent]
    outcome = assert_ok(ctl.request("session.overlay.result", page=page_id))["pageOutcome"]
    assert outcome == {"pageID": page_id, "outcome": "dismissed"}
    # closing the parent takes a page companion along, and Open Recent keeps the group whole (#930)
    page, _, _ = _page_companion(ctl, parent)
    assert assert_ok(ctl.request("session.close", parent))["closed"] == [parent, page]
    entry = assert_ok(ctl.request("recent.list"))["recent"][0]
    assert entry["sessionIDs"] == [parent, page]
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers(
    "session.companion.page.attach",
    "session.overlay.page.serve",
    "field:result.companionPage",
    streams=("session.overlay.page.serve",),
)
def test_page_attach_hands_out_a_claim_only_for_a_page_companion(ctl):
    wid, (parent,) = _workspace(ctl)
    assert_error(ctl.request("session.companion.page.attach", parent), "not a page session")
    page, page_id, path = _page_companion(ctl, parent)
    attached = assert_ok(ctl.request("session.companion.page.attach", page))
    assert (attached["id"], attached["parent"]) == (page, parent)
    handed = attached["companionPage"]
    assert_subset(handed, {"page": page_id, "identity": path.name, "source": {"file": {"path": str(path)}}})
    assert handed["token"]
    # the token is claimed once, under a claim of its own; the attachment serves the page's file
    with ctl.stream("session.overlay.page.serve", handed["token"]) as helper:
        assert helper.reply.ok, helper.reply.raw
        assert helper.reply.result["id"] not in (page, page_id)
        with ctl.stream("session.overlay.page.serve", handed["token"]) as again:
            assert_error(again.reply, "page not claimable")
        helper.send({"kind": "resource", "id": 1, "path": str(path)})
        assert helper.read() == {"kind": "head", "id": 1, "mimeType": "text/html"}
    # a viewer leaving ends nothing here
    assert page in session_ids(ctl.tree(), wid)
    assert_ok(ctl.request("workspace.delete", wid))


# -- Duplicate as Companion

POSIX_SHELL = pytest.mark.requires(
    "posix-shell", reason="the program is typed as a POSIX line, and its copy started on the app's own path"
)
_copies = itertools.count(1)


def _work(ctl):
    """A directory of its own under the instance's root."""
    folder = ctl.instance.root / f"companion-copies-{next(_copies)}"
    folder.mkdir()
    return folder


def _runs(ctl, sid, program, field="foreground"):
    """The tree once `sid`'s `field` pane runs `program` (by its name, whatever path started it, on Windows without
    `.exe`): its argv."""

    def running(tree):
        argv = find_session(tree, sid).get(field) or []
        return argv if argv and os.path.basename(program_argv(argv)[0]) == program else None

    return running(ctl.wait_tree(running))


def _duplicate(ctl, target, **args):
    return assert_ok(ctl.request("session.companion.duplicate", target, **args))


@POSIX_SHELL
@pytest.mark.covers(
    "session.companion.duplicate",
    "field:result.parent",
    "field:tree.session.splitAxis",
    "field:tree.session.splitRatio",
    "field:tree.session.foreground",
    "field:tree.session.splitForegroundShell",
)
def test_duplicate_as_companion_copies_the_split_and_runs_each_program(ctl):
    """The copy keeps the split's axis and ratio and starts each pane's program again in its directory, by the path it
    was started from, its own pane focused on the left (#840, #842)."""
    work = _work(ctl)
    wid = assert_ok(ctl.request("workspace.new"))["id"]
    parent = assert_ok(ctl.request("session.new", workspace=wid, cwd=str(work)))["id"]
    ctl.wait_mounted(parent, "left")
    assert_ok(ctl.request("session.split", parent, mode="on", axis="horizontal"))
    ctl.wait_mounted(parent, "right")
    assert_ok(ctl.request("session.resize", parent, ratio=0.3))
    # both shells at their prompts, after the resize: the right pane copies as a plain shell only then (one still
    # starting runs what its profile runs, which reads as the pane's program where nothing tells it from one: a Windows
    # console has no foreground group, and Git for Windows' profile runs `git --exec-path`), and Git for Windows' bash
    # may drop the first key of the line typed after its pane was resized (`ee copied.txt` on CI), which `_prints`
    # types again
    for pane in ("left", "right"):
        _prints(ctl, parent, pane=pane)
    assert_ok(ctl.request("session.type", parent, pane="left", text="tee copied.txt\n"))
    _runs(ctl, parent, "tee")

    created = _duplicate(ctl, parent)
    copy = created["id"]
    assert created["parent"] == parent
    node = find_session(ctl.tree(), copy)
    assert_subset(node, {"parent": parent, "splitAxis": "horizontal", "active": True})
    assert node["splitRatio"] == pytest.approx(0.3, abs=0.01)
    argv = _runs(ctl, copy, "tee")
    assert os.path.isabs(argv[0]) and argv[1:] == ["copied.txt"], argv
    ctl.wait_tree(lambda tree: find_session(tree, copy).get("splitForegroundShell"))
    assert session_ids(ctl.tree(), wid) == [parent, copy]
    assert_ok(ctl.request("session.type", copy, pane="left", text="from the copy\n"))
    copied = work / "copied.txt"
    wait_until(lambda: copied.exists() and copied.read_text() == "from the copy\n")
    assert_ok(ctl.request("workspace.delete", wid))


@POSIX_SHELL
@pytest.mark.since("0.40.0")
@pytest.mark.parametrize("shells", ["plain", pytest.param("live", marks=LIVE)], indirect=True)
@pytest.mark.covers("session.companion.duplicate", "field:tree.session.foreground", "field:tree.session.splitForeground")
def test_duplicate_as_companion_rebinds_session_and_pane_ids(shells):
    """Both copied programs receive their own session/pane IDs and daemon names, even inside arguments (#843)."""
    ctl = shells
    work = _work(ctl)
    wid = assert_ok(ctl.request("workspace.new"))["id"]

    def mixed(identity):
        letters = itertools.cycle((str.lower, str.upper))
        return "".join(next(letters)(char) if char.isalpha() else char for char in identity)

    def arguments(session, left, right, *, source, originals=None):
        original_session, original_left, original_right = originals or (session, left, right)

        def rebound(identity, spelling):
            # Zero-letter and one-letter UUIDs need not produce any uppercase letter in mixed().
            return identity.lower() if spelling == spelling.lower() else identity.upper()

        session_upper = session.upper() if source else rebound(session, original_session.upper())
        left_upper = left.upper() if source else rebound(left, original_left.upper())
        right_upper = right.upper() if source else rebound(right, original_right.upper())
        daemon = lambda pane: ctl.vocabulary.daemon_prefix + pane.replace("-", "").lower()
        return [
            f"session={session_upper}",
            f"embedded=before{session.lower()}after",
            f"mixed={mixed(session) if source else rebound(session, mixed(original_session))}",
            f"repeat={session_upper}:{session_upper}",
            f"panes={left_upper}:{right_upper}",
            f"pane-lower={left.lower()}",
            f"pane-mixed={mixed(right) if source else rebound(right, mixed(original_right))}",
            f"daemons={daemon(left)}:{daemon(right)}",
            "unrelated=CCCCCCCC-1234-5678-9ABC-0123456789AB",
            "roles=left:right",
            "-",
        ]

    try:
        parent = assert_ok(ctl.request("session.new", workspace=wid, cwd=str(work)))["id"]
        ctl.wait_mounted(parent, "left")
        assert_ok(ctl.request("session.split", parent, mode="on"))
        source = find_session(ctl.wait_mounted(parent, "right"), parent)
        panes = {surface["kind"]: surface["paneID"] for surface in source["surfaces"]}
        original = arguments(parent, panes["left"], panes["right"], source=True)
        # These deliberately absent filenames carry arbitrary argv. After reporting them, cat's final '-' reads
        # terminal stdin indefinitely, so neither a scripting runtime nor files named after future IDs are needed.
        for pane, field in (("left", "foreground"), ("right", "splitForeground")):
            assert_ok(ctl.request("session.type", parent, pane=pane, text=shlex.join(["cat", *original]) + "\n"))
            assert program_argv(_runs(ctl, parent, "cat", field))[1:] == original

        copy = _duplicate(ctl, parent)["id"]
        copied = find_session(ctl.wait_mounted(copy, "left", "right"), copy)
        copied_panes = {surface["kind"]: surface["paneID"] for surface in copied["surfaces"]}
        assert {copy, copied_panes["left"], copied_panes["right"]}.isdisjoint(
            {parent, panes["left"], panes["right"]}
        )
        expected = arguments(
            copy,
            copied_panes["left"],
            copied_panes["right"],
            source=False,
            originals=(parent, panes["left"], panes["right"]),
        )
        for field in ("foreground", "splitForeground"):
            assert program_argv(_runs(ctl, copy, "cat", field))[1:] == expected
        copied = find_session(ctl.tree(), copy)
        assert os.path.realpath(copied["cwd"]) == os.path.realpath(work)
        assert os.path.realpath(copied["splitCwd"]) == os.path.realpath(work)
    finally:
        assert_ok(ctl.request("workspace.delete", wid))


@POSIX_SHELL
@pytest.mark.covers("session.companion.duplicate")
def test_duplicate_as_companion_with_no_select_keeps_the_selection(ctl):
    """A shell at its prompt copies as a plain shell where it sits, after the parent's group; `noSelect` leaves the
    selection alone, and a companion's copy is its parent's (#840)."""
    work = _work(ctl)
    wid = assert_ok(ctl.request("workspace.new"))["id"]
    parent = assert_ok(ctl.request("session.new", workspace=wid, cwd=str(work)))["id"]
    child = _companion(ctl, parent)
    other = assert_ok(ctl.request("session.new", workspace=wid, cwd="/tmp"))["id"]
    ctl.wait_mounted(child, "left")
    _prints(ctl, child)

    copy = _duplicate(ctl, child, noSelect=True)["id"]
    tree = ctl.tree()
    assert session_ids(tree, wid) == [parent, child, copy, other]
    assert_subset(find_session(tree, copy), {"parent": parent, "active": False})
    assert find_session(tree, other)["active"] is True
    assert os.path.realpath(find_session(tree, copy)["cwd"]) == os.path.realpath(work)
    ctl.wait_tree(lambda tree: find_session(tree, copy).get("foregroundShell"))
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.covers("session.companion.duplicate", "session.overlay.open")
def test_duplicate_as_companion_refusals(ctl, adapter):
    """Every pane is checked before anything is created: a page row, a program over the session or over a pane, and
    an unknown target are refused, and nothing is added (#840)."""
    lines = CommandLines.of(adapter, "the covering program")
    wid, (covered, pane_covered) = _workspace(ctl, sessions=2)
    for sid in (covered, pane_covered):
        ctl.wait_mounted(sid, "left")
    page, _, _ = _page_companion(ctl, covered)
    assert_ok(ctl.request("session.overlay.open", covered, command=lines.hold()))
    assert_ok(ctl.request("session.overlay.open", pane_covered, command=lines.hold(), pane="left"))
    before = session_ids(ctl.tree(), wid)

    for target, error in (
        (page, "a page session has no terminal to duplicate"),
        (covered, "a program overlay covers the session; nothing was created"),
        (pane_covered, "left pane is covered by a program overlay; nothing was created"),
        (UNKNOWN, f"no such session: {UNKNOWN}"),
    ):
        assert_error(ctl.request("session.companion.duplicate", target), error)
    assert session_ids(ctl.tree(), wid) == before
    assert_ok(ctl.request("workspace.delete", wid))


@POSIX_SHELL
@pytest.mark.parametrize("shells", ["plain", pytest.param("live", marks=LIVE)], indirect=True)
@pytest.mark.covers("session.companion.duplicate")
def test_a_duplicated_program_pane_closes_when_the_program_exits(shells):
    """A copied program is its pane's own creation command: the pane ends with it, under Live too (#840)."""
    ctl = shells
    work = _work(ctl)
    wid = assert_ok(ctl.request("workspace.new"))["id"]
    parent = assert_ok(ctl.request("session.new", workspace=wid, cwd=str(work)))["id"]
    ctl.wait_mounted(parent, "left")
    assert_ok(ctl.request("session.type", parent, text="cat\n"))
    _runs(ctl, parent, "cat")

    copy = _duplicate(ctl, parent, noSelect=True)["id"]
    _runs(ctl, copy, "cat")
    assert_ok(ctl.request("session.type", copy, text="\x04"))
    ctl.wait_tree(lambda tree: copy not in session_ids(tree, wid))
    assert session_ids(ctl.tree(), wid) == [parent]
    assert_ok(ctl.request("workspace.delete", wid))


# -- page sessions

PAGE_SESSION_FULL_SIZE = "a page session is full size: it takes no --pane, --size-percent, --width or --height"


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.page", "field:result.pageID", "field:tree.session.content", "field:tree.session.htmlOverlays")
def test_page_session_opens_a_top_level_page_row_after_its_targets_group(ctl):
    wid, (target, after) = _workspace(ctl, sessions=2)
    companion = _companion(ctl, target)
    path, _ = _page_file(ctl)
    created = assert_ok(ctl.request("session.page", target, html=str(path)))
    page = created["id"]
    assert created["pageID"]
    # a row of its own, not under the target
    assert_absent(created, "parent")

    tree = _loaded(ctl, page)
    assert session_ids(tree, wid) == [target, companion, page, after]
    node = find_session(tree, page)
    assert_subset(node, {"content": "page", "name": path.name, "realized": False, "overlay": True})
    assert_absent(node, "parent")
    (shown,) = node["htmlOverlays"]
    assert_subset(shown, {"id": created["pageID"], "file": str(path)})
    # it opened in the background, and it can hold companions
    assert node["active"] is False
    held = _companion(ctl, page)
    assert find_session(ctl.tree(), held)["parent"] == page
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.page")
def test_page_session_refusals(ctl):
    wid, (target,) = _workspace(ctl)
    path, _ = _page_file(ctl)
    # a program is no page
    assert_error(ctl.request("session.page", target, command="top"),
                 "a page session needs --html, --url or --markdown")
    for size in ({"pane": "right"}, {"sizePercent": 50}, {"width": 300}, {"height": 300}):
        assert_error(ctl.request("session.page", target, html=str(path), **size), PAGE_SESSION_FULL_SIZE)
    assert_error(ctl.request("session.page", UNKNOWN, html=str(path)), f"no such session: {UNKNOWN}")
    assert session_ids(ctl.tree(), wid) == [target]
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.page", "session.close", "recent.list", "recent.open", "field:tree.session.content")
def test_open_recent_brings_a_page_session_back_with_its_companions(ctl):
    wid, (target,) = _workspace(ctl)
    path, title = _page_file(ctl)
    page = assert_ok(ctl.request("session.page", target, html=str(path)))["id"]
    terminal = _companion(ctl, page)
    held, _, _ = _page_companion(ctl, page)
    assert assert_ok(ctl.request("session.close", page))["closed"] == [page, terminal, held]
    entry = assert_ok(ctl.request("recent.list"))["recent"][0]
    assert entry["sessionIDs"] == [page, terminal, held]

    assert_ok(ctl.request("recent.open", entry["id"]))
    tree = _loaded(ctl, page, title)
    assert session_ids(tree, wid) == [target, page, terminal, held]
    assert_subset(find_session(tree, page), {"content": "page"})
    assert_absent(find_session(tree, page), "parent")
    assert find_session(tree, terminal)["parent"] == page
    assert_subset(find_session(tree, held), {"content": "page", "parent": page})
    assert_ok(ctl.request("workspace.delete", wid))


def _closing_page_file(ctl):
    """A page whose script closes its window as it loads."""
    path, _ = _page_file(ctl)
    path.write_text("<!doctype html><title>Closing</title><body><script>window.close()</script><p>bye</p></body>")
    return path


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.page", "pick.open", "pick.cancel", "recent.list")
def test_a_page_sessions_own_close_closes_its_row_once_and_waits_for_a_pending_pick(ctl):
    wid, (target,) = _workspace(ctl)
    path = _closing_page_file(ctl)
    page = assert_ok(ctl.request("session.page", target, html=str(path), javascript=True))["id"]
    ctl.wait_tree(lambda tree: page not in session_ids(tree, wid))
    assert session_ids(ctl.tree(), wid) == [target]
    recorded = [item["sessionIDs"] for item in assert_ok(ctl.request("recent.list"))["recent"]]
    assert recorded.count([page]) == 1

    pick = assert_ok(ctl.request("pick.open", items=[{"id": "a", "label": "Alpha"}], prompt="Hold"))["id"]
    held = assert_ok(ctl.request("session.page", target, html=str(path), javascript=True))["id"]
    _loaded(ctl, held)
    assert session_ids(ctl.tree(), wid) == [target, held]
    assert_ok(ctl.request("pick.cancel", pick))
    ctl.wait_tree(lambda tree: held not in session_ids(tree, wid))
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.page")
def test_page_sessions_that_close_themselves_in_a_row_leave_the_app_answering(ctl):
    wid, (target,) = _workspace(ctl)
    path = _closing_page_file(ctl)
    # each close stays undoable for some seconds, so the closed rows are held at the same time
    for _ in range(3):
        page = assert_ok(ctl.request("session.page", target, html=str(path), javascript=True))["id"]
        ctl.wait_tree(lambda tree, page=page: page not in session_ids(tree, wid))
    for _ in range(5):
        other = assert_ok(ctl.request("workspace.new"))["id"]
        assert_ok(ctl.request("workspace.delete", other))
    assert session_ids(ctl.tree(), wid) == [target]
    assert_ok(ctl.request("workspace.delete", wid))


# -- Convert to Companion


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.companion.convert", "field:result.parent", "field:tree.session.parent")
def test_convert_nests_a_session_with_its_companions_under_a_fresh_session_in_its_slot(ctl):
    wid, (before, converted, after) = _workspace(ctl, sessions=3)
    companion = _companion(ctl, converted)
    result = assert_ok(ctl.request("session.companion.convert", converted))
    fresh = result["parent"]
    assert result["id"] == converted and fresh not in (before, converted, companion, after)

    tree = ctl.tree()
    # the fresh session takes the slot; the converted one and its companions follow it as its companions
    assert session_ids(tree, wid) == [before, fresh, converted, companion, after]
    assert_absent(find_session(tree, fresh), "parent")
    assert find_session(tree, converted)["parent"] == fresh
    assert find_session(tree, companion)["parent"] == fresh
    assert find_session(tree, fresh)["cwd"] == find_session(tree, converted)["cwd"]
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.companion.convert")
def test_convert_resolves_its_target(ctl):
    assert_error(ctl.request("session.companion.convert", UNKNOWN), f"no such session: {UNKNOWN}")


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.companion.convert")
def test_convert_refuses_a_companion_and_changes_nothing(ctl):
    wid, (parent,) = _workspace(ctl)
    companion = _companion(ctl, parent)
    assert_error(ctl.request("session.companion.convert", companion), "already a companion")
    tree = ctl.tree()
    assert session_ids(tree, wid) == [parent, companion]
    assert find_session(tree, companion)["parent"] == parent
    assert_ok(ctl.request("workspace.delete", wid))


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.companion.convert", "field:result.parent")
def test_a_converted_session_keeps_its_name_and_flag_and_ends_selected(ctl):
    wid, (task, other) = _workspace(ctl, sessions=2)
    assert_ok(ctl.request("session.rename", task, name="task"))
    assert_ok(ctl.request("session.flag", task, mode="on"))
    assert_ok(ctl.request("session.select", other))
    fresh = assert_ok(ctl.request("session.companion.convert", task))["parent"]
    tree = ctl.tree()
    converted = find_session(tree, task)
    assert (converted["name"], converted.get("flagged"), converted["parent"]) == ("task", True, fresh)
    assert find_session(tree, fresh).get("flagged") is not True
    assert active_session_id(tree) == task
    assert_ok(ctl.request("session.flag", task, mode="off"))
    assert_ok(ctl.request("workspace.delete", wid))


def _refused_copy(ctl, sid, error):
    """The copy of `sid` is refused with `error` and creates nothing."""
    before = session_ids(ctl.tree())
    assert_error(ctl.request("session.companion.duplicate", sid), error)
    assert session_ids(ctl.tree()) == before


@POSIX_SHELL
@pytest.mark.skipif(sys.platform == "win32", reason="a Windows path in an argument holds backslashes, and is copied")
@pytest.mark.covers("session.companion.duplicate")
def test_duplicate_as_companion_refuses_a_program_whose_arguments_hold_a_backslash(ctl):
    sid = assert_ok(ctl.request("session.new", cwd=str(_work(ctl))))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.type", sid, text="cat 'a\\b' -\n"))
        _runs(ctl, sid, "cat")
        _refused_copy(
            ctl,
            sid,
            "left pane: the foreground program's arguments contain a backslash, which cannot be copied; nothing was "
            "created",
        )
    finally:
        assert_ok(ctl.request("session.close", sid))


@POSIX_SHELL
@pytest.mark.skipif(sys.platform != "linux", reason="Linux alone tells that a running program's file is gone")
@pytest.mark.covers("session.companion.duplicate", "field:tree.session.foreground")
def test_duplicate_as_companion_finds_the_program_the_pane_started(ctl):
    """A program started by a path below the pane's directory runs again by its whole path. Once its file is gone, a
    path names nothing to start, and a bare name starts the next program of that name in the pane's own `PATH`."""
    work = _work(ctl)
    first, second = work / "first", work / "second"
    for folder in (first, second):
        folder.mkdir()
        shutil.copy2(shutil.which("cat"), folder / "copied-cat")
    wid = assert_ok(ctl.request("workspace.new"))["id"]
    try:
        by_path, by_name = (
            assert_ok(ctl.request("session.new", workspace=wid, cwd=str(work)))["id"] for _ in range(2)
        )
        for sid, line in ((by_path, "./first/copied-cat"), (by_name, f"PATH='{first}:{second}':$PATH; copied-cat")):
            ctl.wait_mounted(sid, "left")
            assert_ok(ctl.request("session.type", sid, text=f"{line}\n"))
            _runs(ctl, sid, "copied-cat")
        copy = _duplicate(ctl, by_path, noSelect=True)["id"]
        assert _runs(ctl, copy, "copied-cat") == [str(first / "copied-cat")]
        assert_ok(ctl.request("session.close", copy))

        (first / "copied-cat").unlink()
        _refused_copy(
            ctl, by_path, "left pane: the foreground program's executable path cannot be read; nothing was created"
        )
        copy = _duplicate(ctl, by_name, noSelect=True)["id"]
        assert _runs(ctl, copy, "copied-cat") == [str(second / "copied-cat")]
    finally:
        assert_ok(ctl.request("workspace.delete", wid))
