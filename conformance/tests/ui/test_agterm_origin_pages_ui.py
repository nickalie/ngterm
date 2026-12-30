"""Pages of a real agterm origin (`agterm-peer`, a Rust-only extension) under a user's pointer: upstream's own
`agterm-server` (`agterm_conformance.agterm_server`) hands them to the row attached from it. They are made for agterm,
so they use agterm's names: a `data-agterm` form, which needs no JavaScript, and the `agterm:files` event.
test_agterm_peer_server.py has the pages that a script alone drives."""

import json

import pytest
from agterm_conformance.agterm_server import AgtermServer
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.x11_transfer import drop_files

pytestmark = [
    pytest.mark.requires(
        "agterm-peer",
        reason="attaching an upstream agterm is the Rust build's extension; agterm attaches only agterm",
    ),
    pytest.mark.requires("posix-command-line", reason="the private sshd uses a POSIX shell"),
]

OVER_SSH = 60.0
FORM = """<!doctype html><title>Form</title><body style="margin:0">
<form data-agterm="session.overlay.submit"><input type="hidden" name="value" value="from the form">
<button style="position:fixed;inset:0;width:100%;height:100%">Send</button></form>"""
DROP_TARGET = """<!doctype html><title>ready</title><body style="margin:0;height:100vh"><script>
for (const name of ["agterm:files", "ngterm:files"]) {
  addEventListener(name, (event) => { document.title = JSON.stringify([name, event.detail.paths]); });
}
</script>"""


@pytest.fixture(scope="module")
def server(tmp_path_factory):
    server = AgtermServer(tmp_path_factory.mktemp("agterm-server"))
    try:
        yield server.start()
    finally:
        server.stop()


@pytest.fixture
def origin(server):
    return Ctl(server.instance)


@pytest.fixture
def attached(server, origin, launch):
    """A session of the server and the viewer whose selected row presents it."""
    viewer = launch(path_prefix=server.viewer_path)
    sid = assert_ok(origin.request("session.new", name="pages"))["id"]
    local = assert_ok(ssh_bound_request(viewer, "live.attach", sid, host=f"agterm:{server.host}"))["id"]
    viewer.wait_mounted(local, "left", timeout=OVER_SSH)
    assert_ok(viewer.request("session.select", local))
    viewer.wait_tree(
        lambda tree: (find_session(tree, local).get("presentation") or {}).get("mode") == "presenter", timeout=OVER_SSH
    )
    yield viewer, sid, local
    assert_ok(origin.request("session.close", sid))


def _open(server, origin, attached, html, **args):
    viewer, sid, local = attached
    file = server.instance.home / "page.html"
    file.write_text(html)
    page = assert_ok(origin.request("session.overlay.open", sid, html=str(file), **args))["pageID"]
    _wait_title(viewer, local, lambda title: title in ("Form", "ready"))
    return page


def _wait_title(viewer, local, wanted):
    def titled(tree):
        pages = find_session(tree, local).get("htmlOverlays", [])
        assert len(pages) == 1 and pages[0]["state"] == "loaded" and wanted(pages[0].get("title") or ""), pages
        return True

    return find_session(viewer.wait_tree(titled, timeout=OVER_SSH), local)["htmlOverlays"][0]["title"]


@pytest.mark.covers("session.overlay.submit", "ui:htmlOverlay.page")
def test_a_form_tagged_for_agterm_submits_with_the_pages_javascript_off(server, origin, attached, ui_for):
    page = _open(server, origin, attached, FORM)
    ui_for(attached[0]).mouse_click("htmlOverlay.page")
    submitted = {"pageID": page, "outcome": "submitted", "value": "from the form"}
    origin.wait_response(
        "session.overlay.result", None,
        lambda reply: assert_ok(reply)["pageOutcome"] == submitted, timeout=OVER_SSH, page=page,
    )


@pytest.mark.requires("private-clipboard", reason="the drag source is an X11 client on the private Xvfb")
@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "ui:htmlOverlay.page")
def test_a_drop_on_an_accepting_page_of_agterm_gives_agterms_event(server, origin, attached, ui_for, tmp_path):
    _open(server, origin, attached, DROP_TARGET, javascript=True, acceptFiles=True)
    viewer, _, local = attached
    ui = ui_for(viewer)
    dropped = tmp_path / "a b.txt"
    dropped.write_text("hello")
    left, top, width, height = ui.frame("htmlOverlay.page")
    drop_files(viewer.instance.ui.display, int(left + width / 2), int(top + height / 2), [dropped])
    event, [copy] = json.loads(_wait_title(viewer, local, lambda title: title.startswith("[")))
    assert event == "agterm:files"
    assert copy != str(dropped) and copy.endswith("/a b.txt"), copy
    with open(copy, encoding="utf-8") as copied:
        assert copied.read() == "hello"


test_a_drop_on_an_accepting_page_of_agterm_gives_agterms_event_below_the_level = ported_ahead(
    test_a_drop_on_an_accepting_page_of_agterm_gives_agterms_event
)
