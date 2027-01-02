"""The Linux build's page worker (`ngterm-web`, the process its HTML pages' engine runs in) when it breaks: a worker that
ends, fails a read or stops reading during its start fails the start, one that breaks its protocol later fails every
page for the rest of the run, a frame it sends for a page the app closed is dropped, so is a page's request the app
answers after the page closed, and a worker whose app quit ends, also one that no longer answers, which does not hold
the quit. Each page's web process lives as long as its
page: a closed page's process ends, even one whose script never returns, and a hidden or open page keeps its own. A
Rust-only extension (capability `web-worker-faults`, conformance/docs/rust-build.md > Rust-only extensions): each test
launches an instance of its own, a fault test's worker playing one fault (`launch(web_worker_fault=...)`), since the
engine starts once per process and a failed one stays failed."""

import os
import signal
import time
from pathlib import Path

import pytest
from agterm_conformance import clock, llvm_profiles
from agterm_conformance.match import assert_error, assert_ok, find_session
from agterm_conformance.plugin import Ctl

pytestmark = pytest.mark.requires(
    "web-worker-faults",
    reason="a Rust-only extension: upstream's pages run in the app, with no worker to break and no WPE web process",
)

NOT_STARTED = "the web engine did not start: the WPE worker failed: "
ENDED = "the web engine ended unexpectedly; restart ngterm to show pages again"
REFUSED = "session.overlay.open: html overlays are not available here: "
WORKER_PROGRAMS = ("ngterm-web", "bwrap")
WAIT = 20.0
# the app gives a worker that does not answer 1 s; the rest is for a loaded host
UNANSWERED_QUIT = 4.0


def _page(ctl, sid, name, body):
    path = ctl.instance.root / name
    path.write_text(f"<!doctype html><title>{body}</title><p>{body}</p>", encoding="utf-8")
    return assert_ok(ctl.request("session.overlay.open", sid, html=str(path)))["pageID"]


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _page_state(ctl, sid, page, state):
    def reached(tree):
        (found,) = [entry for entry in find_session(tree, sid).get("htmlOverlays", []) if entry["id"] == page]
        assert found["state"] == state, found
        return found

    reached.__qualname__ = f"page {page} {state}"
    return reached(ctl.wait_tree(reached))


def _evaluated_text_page(ctl, sid):
    """Opens a text page in `sid` and searches it: the app has the loaded page evaluate the search."""
    path = ctl.instance.root / "evaluated.txt"
    path.write_text("a text page\n", encoding="utf-8")
    page = assert_ok(ctl.request("session.overlay.open", sid, textFile=str(path)))["pageID"]
    _page_state(ctl, sid, page, "loaded")
    assert_ok(ctl.request("session.overlay.search", sid, text="text"))


def _refused(ctl, reason):
    path = ctl.instance.root / "later.html"
    path.write_text("<!doctype html><title>later</title>", encoding="utf-8")
    assert_error(ctl.request("session.overlay.open", _new(ctl), html=str(path)), REFUSED + reason)


def _parent(pid):
    """`pid`'s parent, or None once it is gone."""
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
    except OSError:
        return None
    # the program's name is in parentheses and may hold spaces: the fields after it are space-separated
    return int(stat.rsplit(")", 1)[1].split()[1])


def _ended(pid):
    """Whether `pid` is gone, or a zombie nobody reaped yet."""
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
    except OSError:
        return True
    return stat.rsplit(")", 1)[1].split()[0] == "Z"


def _workers(instance):
    """The app's page worker processes still running: its children running `ngterm-web`, or the `bwrap` a worker
    re-executes itself under, but not the `ngterm-web --probe` each engine start runs first."""
    found = []
    for entry in os.scandir("/proc"):
        if not entry.name.isdigit() or _parent(int(entry.name)) != instance.process.pid:
            continue
        try:
            program = os.path.basename(os.readlink(f"/proc/{entry.name}/exe"))
            arguments = Path(f"/proc/{entry.name}/cmdline").read_bytes().split(b"\0")
        except OSError:
            continue
        if program in WORKER_PROGRAMS and b"--probe" not in arguments and not _ended(int(entry.name)):
            found.append(int(entry.name))
    return found


def _worker(instance):
    """The app's page worker, once it started one."""
    deadline = clock.monotonic() + WAIT
    while not (found := _workers(instance)):
        assert clock.monotonic() < deadline, f"the app started no page worker within {WAIT}s"
        time.sleep(0.05)
    (worker,) = found
    return worker


def _wait_ended(pid, what):
    deadline = clock.monotonic() + WAIT
    while not _ended(pid):
        assert clock.monotonic() < deadline, f"{what} within {WAIT}s"
        time.sleep(0.05)


@pytest.fixture
def faulty(adapter, request):
    """An instance of its own whose page worker plays the fault the test is parametrized with."""
    instance = adapter.launch(web_worker_fault=request.param)
    try:
        yield Ctl(instance)
    finally:
        adapter.stop(instance)


@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize(
    ("faulty", "reason"),
    [
        # the worker's socket ends before its hello
        ("end-before-hello", "the worker ended while starting"),
        # the worker says no hello and its read of the configuration fails: it ends while the app waits for the hello
        ("timeout-before-hello", "the worker ended while starting"),
        # the worker reads nothing past its hello, so the configuration the app sends it cannot go
        ("deaf-after-hello", "Broken pipe (os error 32)"),
    ],
    indirect=["faulty"],
    ids=["end-before-hello", "timeout-before-hello", "deaf-after-hello"],
)
def test_a_page_worker_that_breaks_its_start_fails_the_pages(faulty, reason):
    first_session = _new(faulty)
    first = _page(faulty, first_session, "first.html", "first")
    assert _page_state(faulty, first_session, first, "failed")["error"] == NOT_STARTED + reason
    # the engine starts once per process: a later page is refused for the same reason
    _refused(faulty, NOT_STARTED + reason)


@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("faulty", ["hello-on-evaluate"], indirect=True)
def test_a_page_worker_that_breaks_its_protocol_fails_every_page(faulty):
    # a text page's first evaluation (a search) gets a second hello back: the app drops the worker, the evaluation
    # still waiting, and its socket's end ends the worker
    sid = _new(faulty)
    _evaluated_text_page(faulty, sid)
    (text,) = find_session(faulty.wait_tree(_failed_page(sid)), sid)["htmlOverlays"]
    assert text["error"] == ENDED, text
    deadline = clock.monotonic() + WAIT
    while _workers(faulty.instance):
        assert clock.monotonic() < deadline, f"the page worker did not end within {WAIT}s of its app's hang-up"
        time.sleep(0.05)
    # the engine stays ended: a later page is refused
    _refused(faulty, ENDED)


def _failed_page(sid):
    def failed(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        assert page["state"] == "failed", page
        return True

    failed.__qualname__ = "the text page failed"
    return failed


@pytest.mark.covers("session.overlay.open", "session.overlay.close", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("faulty", ["frame-after-close"], indirect=True)
def test_a_frame_of_a_page_the_app_closed_is_dropped(faulty):
    # the worker answers the close with a frame of the closed page, which the app no longer knows
    sid = _new(faulty)
    closed = _page(faulty, sid, "closed.html", "closed")
    _page_state(faulty, sid, closed, "loaded")
    assert_ok(faulty.request("session.overlay.close", sid))
    faulty.wait_tree(lambda tree: "htmlOverlays" not in find_session(tree, sid))
    shown = _page(faulty, sid, "shown.html", "shown")
    assert _page_state(faulty, sid, shown, "loaded")["id"] == shown


@pytest.mark.covers("session.overlay.open")
@pytest.mark.parametrize("faulty", ["hello-after-hang-up"], indirect=True)
def test_a_page_worker_whose_app_quits_during_its_start_ends(faulty):
    # the worker says its hello only once the app hung up: the app quits while its start waits for it
    _page(faulty, _new(faulty), "starting.html", "starting")
    worker = _worker(faulty.instance)
    faulty.instance.process.send_signal(signal.SIGTERM)
    clock.wait_process(faulty.instance.process, WAIT)
    assert _ended(worker), "the page worker outlives the app that quit"


@pytest.mark.covers("session.overlay.open")
@pytest.mark.parametrize("faulty", ["hello-after-hang-up"], indirect=True)
def test_a_page_worker_whose_app_dies_during_its_start_ends(faulty):
    _page(faulty, _new(faulty), "starting.html", "starting")
    worker = _worker(faulty.instance)
    process = faulty.instance.process
    process.kill()
    clock.wait_process(process, WAIT)
    llvm_profiles.record_lost(process.pid, process.args[0], "a test killed the app")
    _wait_ended(worker, "the page worker did not end after its app died")


@pytest.mark.covers("session.overlay.open", "session.overlay.close", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("faulty", ["reply-after-close"], indirect=True)
def test_a_page_closed_while_its_request_waits_closes(faulty):
    # the page's own request closes it, and the worker holds the app's answer until the close: the page's waiting
    # request ends with the page, and the answer finds no request left
    sid = _new(faulty)
    path = faulty.instance.root / "closing.html"
    path.write_text(
        "<!doctype html><title>closing</title>"
        "<script>addEventListener('load', () => ngterm.request('session.overlay.close'))</script>",
        encoding="utf-8",
    )
    assert_ok(faulty.request("session.overlay.open", sid, html=str(path), javascript=True))
    faulty.wait_tree(lambda tree: "htmlOverlays" not in find_session(tree, sid))
    # the late answer leaves the worker serving: a later page still loads
    after = _page(faulty, sid, "after.html", "after")
    assert _page_state(faulty, sid, after, "loaded")["id"] == after


def _page_failed_with(sid, page, reason):
    def failed(tree):
        (found,) = [entry for entry in find_session(tree, sid).get("htmlOverlays", []) if entry["id"] == page]
        assert (found["state"], found.get("error")) == ("failed", reason), found
        return True

    failed.__qualname__ = f"page {page} failed with {reason!r}"
    return failed


@pytest.mark.covers("session.overlay.reload", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("faulty", ["hello-on-evaluate"], indirect=True)
def test_a_reload_after_the_engine_ended_fails_again_with_its_reason(faulty):
    sid = _new(faulty)
    page = _page(faulty, sid, "shown.html", "shown")
    _page_state(faulty, sid, page, "loaded")
    # a text page's first evaluation ends the engine, and with it every page
    _evaluated_text_page(faulty, _new(faulty))
    faulty.wait_tree(_page_failed_with(sid, page, ENDED))
    for args in ({"current": True}, {}):
        assert assert_ok(faulty.request("session.overlay.reload", sid, **args))["id"] == sid
        faulty.wait_tree(_page_failed_with(sid, page, ENDED))
        # no load the reload began is left waiting on the ended engine
        time.sleep(1)
        assert _page_failed_with(sid, page, ENDED)(faulty.tree())


# -- a page's web process lives as long as its page

WEB_PROCESS = "WPEWebProcess"
# once loaded, the page's script never returns, so its web process never reads WebKit's shutdown message
HUNG = (
    "<!doctype html><title>hung</title><script>"
    "addEventListener('load', () => setTimeout(() => { for (;;) {} }, 0));"
    "</script>"
)
# a script that runs on and on but rests between its turns
TICKING = (
    "<!doctype html><title>ticking</title><script>"
    "let turns = 0;"
    "(function tick() { const start = Date.now(); while (Date.now() - start < 200) {}"
    " document.title = 'ticking ' + ++turns; setTimeout(tick, 0); })();"
    "</script>"
)
PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010804000000b51c0c020000000b4944415478da63"
    "64f80f00010501012718e3660000000049454e44ae426082"
)


def _group(pid):
    """The processes still running in the process group that `pid` leads, by name."""
    found = {}
    for entry in os.scandir("/proc"):
        if not entry.name.isdigit():
            continue
        try:
            name, fields = Path(f"/proc/{entry.name}/stat").read_text().split("(", 1)[1].rsplit(")", 1)
        except OSError:
            continue
        state, _, group = fields.split()[:3]
        if int(group) == pid and state != "Z":
            found[int(entry.name)] = name
    return found


def _parents():
    """Each running process's parent, by pid."""
    parents = {}
    for entry in os.scandir("/proc"):
        if entry.name.isdigit() and (parent := _parent(int(entry.name))) is not None:
            parents[int(entry.name)] = parent
    return parents


def _web_processes(instance):
    """The web processes of the app's pages still running: the `WPEWebProcess`es under the app's process tree."""
    parents = _parents()
    tree = {instance.process.pid}
    grew = True
    while grew:
        below = {pid for pid, parent in parents.items() if parent in tree} - tree
        tree |= below
        grew = bool(below)
    found = set()
    for pid in tree:
        try:
            program = Path(f"/proc/{pid}/comm").read_text().strip()
        except OSError:
            continue
        if program == WEB_PROCESS and not _ended(pid):
            found.add(pid)
    return found


def _wait_web_processes(instance, count, what):
    deadline = clock.monotonic() + WAIT
    while len(found := _web_processes(instance)) != count:
        assert clock.monotonic() < deadline, f"{what}: {sorted(found)} after {WAIT}s"
        time.sleep(0.05)
    return found


def _cpu_seconds(pid):
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    except OSError:
        return 0.0
    # utime and stime, the 14th and 15th fields of the whole line
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def _wait_spinning(pids):
    """Waits until each of `pids` runs its page's endless script: it takes most of a CPU over a second."""
    deadline = clock.monotonic() + WAIT
    while True:
        before = {pid: _cpu_seconds(pid) for pid in pids}
        time.sleep(1)
        idle = [pid for pid in pids if _cpu_seconds(pid) - before[pid] < 0.5]
        if not idle:
            return
        assert clock.monotonic() < deadline, f"the hung pages' web processes {idle} do not spin after {WAIT}s"


def _title(ctl, sid, page, check):
    def reached(tree):
        (found,) = [entry for entry in find_session(tree, sid).get("htmlOverlays", []) if entry["id"] == page]
        assert found["state"] == "loaded" and check(found.get("title", "")), found
        return found["title"]

    reached.__qualname__ = f"page {page} title"
    return reached(ctl.wait_tree(reached))


def _scripted(ctl, sid, name, body, title):
    path = ctl.instance.root / name
    path.write_text(body, encoding="utf-8")
    page = assert_ok(ctl.request("session.overlay.open", sid, html=str(path), javascript=True))["pageID"]
    _title(ctl, sid, page, title)
    return page


@pytest.mark.covers("session.overlay.open", "session.overlay.close", "session.overlay.reload", "session.close")
@pytest.mark.parametrize("close", ["overlay", "session"])
def test_a_closed_busy_page_ends_its_web_process_and_an_open_page_keeps_its_own(app, ctl, close):
    kept = _new(ctl)
    kept_page = _page(ctl, kept, "kept.html", "kept")
    _page_state(ctl, kept, kept_page, "loaded")
    (kept_process,) = _wait_web_processes(app, 1, "the open page has no web process of its own")
    busy = _new(ctl)
    _scripted(ctl, busy, "hung.html", HUNG, lambda title: title == "hung")
    (busy_process,) = _wait_web_processes(app, 2, "the busy page has no web process of its own") - {kept_process}
    _wait_spinning([busy_process])
    if close == "overlay":
        assert_ok(ctl.request("session.overlay.close", busy))
    else:
        assert_ok(ctl.request("session.close", busy))
    # a busy script never lets its web process handle WebKit's shutdown: only the close's kill ends it
    _wait_ended(busy_process, "the closed busy page's web process still runs")
    assert _web_processes(app) == {kept_process}
    # the open page still answers: a reload shows the file's new title
    (ctl.instance.root / "kept.html").write_text("<!doctype html><title>kept again</title>", encoding="utf-8")
    assert_ok(ctl.request("session.overlay.reload", kept))
    _title(ctl, kept, kept_page, lambda title: title == "kept again")


@pytest.mark.covers("session.overlay.open", "session.overlay.close", "session.overlay.search")
def test_pages_of_every_kind_closed_in_two_sessions_leave_no_web_process(app, ctl):
    root = ctl.instance.root
    (root / "kept.txt").write_text("".join(f"line {n}\n" for n in range(1, 301)), encoding="utf-8")
    (root / "requests.log").write_text("".join(f"request {n} ok\n" for n in range(1, 301)), encoding="utf-8")
    (root / "notes.md").write_text("# Notes\n\nSome *text*.\n", encoding="utf-8")
    (root / "picture.png").write_bytes(PNG)
    (root / "hung.html").write_text(HUNG, encoding="utf-8")
    kept = _new(ctl)
    assert_ok(ctl.request("session.overlay.open", kept, textFile=str(root / "kept.txt")))
    (kept_process,) = _wait_web_processes(app, 1, "the open text page has no web process of its own")
    sessions = (_new(ctl), _new(ctl))
    kinds = [
        {"html": str(root / "hung.html"), "javascript": True},
        {"textFile": str(root / "kept.txt")},
        {"textFile": str(root / "requests.log"), "tail": 100, "followFile": True},
        {"markdownFile": str(root / "notes.md")},
        {"image": str(root / "picture.png")},
    ]
    for kind in kinds:
        pages = [assert_ok(ctl.request("session.overlay.open", sid, **kind))["pageID"] for sid in sessions]
        for sid, page in zip(sessions, pages):
            _page_state(ctl, sid, page, "loaded")
        opened = _wait_web_processes(app, 3, f"the two {kind} pages have no web process each") - {kept_process}
        if "html" in kind:
            _wait_spinning(opened)
        for sid in sessions:
            assert_ok(ctl.request("session.overlay.close", sid))
        assert _wait_web_processes(app, 1, f"the closed {kind} pages leave web processes") == {kept_process}
    # the page left open still searches its text
    assert_ok(ctl.request("session.overlay.search", kept, text="line 299"))

    def counted(tree):
        (page,) = find_session(tree, kept)["htmlOverlays"]
        assert page["text"].get("search", {}).get("matches") == 1, page
        return True

    ctl.wait_tree(counted)


@pytest.mark.covers("session.overlay.open", "session.overlay.hide", "session.overlay.show", "session.overlay.close")
def test_a_hidden_page_keeps_its_web_process_and_runs_on(app, ctl):
    sid = _new(ctl)
    page = _scripted(ctl, sid, "ticking.html", TICKING, lambda title: title.startswith("ticking "))
    (process,) = _wait_web_processes(app, 1, "the ticking page has no web process of its own")
    assert_ok(ctl.request("session.overlay.hide", sid))
    # hide is not close: the hidden page's script runs on in the same process
    hidden_at = _title(ctl, sid, page, lambda title: True)
    _title(ctl, sid, page, lambda title: title != hidden_at)
    assert _web_processes(app) == {process}
    assert_ok(ctl.request("session.overlay.show", sid))
    shown_at = _title(ctl, sid, page, lambda title: True)
    _title(ctl, sid, page, lambda title: title != shown_at)
    assert _web_processes(app) == {process}
    assert_ok(ctl.request("session.overlay.close", sid))
    _wait_ended(process, "the closed page's web process still runs")


@pytest.mark.covers("session.overlay.open")
def test_a_page_worker_that_does_not_answer_does_not_hold_the_quit(app, ctl):
    sid = _new(ctl)
    page = _page(ctl, sid, "open.html", "open")
    _page_state(ctl, sid, page, "loaded")
    worker = _worker(ctl.instance)
    group = _group(worker)
    assert WEB_PROCESS in group.values(), group
    for pid, name in group.items():
        if not name.startswith("WPE"):
            os.kill(pid, signal.SIGSTOP)
    ctl.instance.process.send_signal(signal.SIGTERM)
    clock.wait_process(ctl.instance.process, UNANSWERED_QUIT)
    assert not _group(worker), "processes of the page worker outlive the app"
