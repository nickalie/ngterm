"""A page of a local HTML file that loads itself again: it shows its file as the file is now, with its script and its
bridge, as after `session.overlay.reload`. The page waits for the new name of its session before it loads itself, so
that the test changes the file first."""

import json
import uuid

import pytest
from agterm_conformance.match import assert_ok, find_session

BLANK = pytest.mark.upstream_bug(
    "a-text-page-that-loads-itself-is-blank",
    reason="loadOriginal (HtmlPageWebView.swift) loads a file without a grant as a string at about:blank, and "
    "HtmlNavigationPolicy allows about:, so a load by the page itself gets the empty about:blank",
)

FIRST = """<!doctype html><title>first</title><body><script>
const app = window.ngterm ?? window.agterm;
const submit = (method) => {
  const form = document.createElement("form");
  form.method = method;
  document.body.append(form);
  form.submit();
};
const follow = (href) => {
  const link = document.createElement("a");
  link.setAttribute("href", href);
  document.body.append(link);
  link.click();
};
const refresh = () => {
  const meta = document.createElement("meta");
  meta.httpEquiv = "refresh";
  meta.content = "0";
  document.head.append(meta);
};
(async () => {
  while (!JSON.stringify(await app.request("tree")).includes(GO)) await new Promise((done) => setTimeout(done, 100));
  WAY;
})();
</script>"""
SECOND = """<!doctype html><title>second</title><script>
(window.ngterm ?? window.agterm).request("tree").then(() => { document.title = "second, with its bridge"; });
</script>"""
WAYS = {
    "reload": "location.reload()",
    "address": "location.href = location.href",
    "replace": "location.replace(location.href)",
    "link": 'follow("")',
    "history": "history.go(0)",
    "refresh": "refresh()",
    "get": 'submit("get")',
    "post": 'submit("post")',
}
ONCE = """<!doctype html><title>first</title><script>
const typed = () => performance.navigation.type === 1 && performance.getEntriesByType("navigation")[0]?.type === "reload";
if (SEEN) document.title = "loaded itself once"; else { MARK; }
</script>"""
GUARDS = {
    "fragment": ("location.hash === '#seen'", "location.hash = 'seen'; location.reload()"),
    "query": ("location.search === '?seen'", "location.search = '?seen'"),
    "state": ("history.state?.seen", "history.replaceState({ seen: true }, ''); location.reload()"),
    "type": ("typed()", "location.reload()"),
}


def _titled(ctl, sid, title):
    def titled(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        assert page["state"] == "loaded" and page.get("title") == title, page
        return True

    titled.__qualname__ = f"the page {title!r}"
    (page,) = find_session(ctl.wait_tree(titled, timeout=20.0), sid)["htmlOverlays"]
    return page


def _session(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _loads_itself(ctl, way, row=False, granted=False):
    folder = ctl.instance.root / f"itself-{uuid.uuid4()}"
    folder.mkdir()
    path, go = folder / "page.html", f"go-{uuid.uuid4()}"
    path.write_text(FIRST.replace("GO", json.dumps(go)).replace("WAY", WAYS[way]), encoding="utf-8")
    args = {"html": str(path), "javascript": True, **({"cwd": str(folder)} if granted else {})}
    opened = [_session(ctl)]
    try:
        if row:
            opened.append(assert_ok(ctl.request("session.page", opened[0], **args))["id"])
        else:
            assert_ok(ctl.request("session.overlay.open", opened[0], **args))
        sid = opened[-1]
        first = _titled(ctl, sid, "first")
        path.write_text(SECOND, encoding="utf-8")
        assert_ok(ctl.request("session.rename", sid, name=go))
        second = _titled(ctl, sid, "second, with its bridge")
        assert (second["id"], second["file"]) == (first["id"], first["file"])
    finally:
        for sid in reversed(opened):
            ctl.request("session.close", sid)


@BLANK
@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("way", list(WAYS))
def test_a_file_page_that_loads_itself_shows_its_file_again(ctl, way):
    _loads_itself(ctl, way)


@BLANK
@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("guard", list(GUARDS))
def test_a_file_page_that_loads_itself_once_can_tell_that_it_did(ctl, guard):
    """The page loads itself while it loads, and stops when it sees what a browser keeps for it."""
    path = ctl.instance.root / f"once-{uuid.uuid4()}.html"
    seen, mark = GUARDS[guard]
    path.write_text(ONCE.replace("SEEN", seen).replace("MARK", mark), encoding="utf-8")
    sid = _session(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, html=str(path), javascript=True))
        _titled(ctl, sid, "loaded itself once")
    finally:
        ctl.request("session.close", sid)


@BLANK
@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.page", "field:tree.session.htmlOverlays")
def test_a_page_row_that_loads_itself_shows_its_file_again(ctl):
    _loads_itself(ctl, "reload", row=True)


@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_a_page_with_a_grant_that_loads_itself_shows_its_file_again(ctl):
    _loads_itself(ctl, "reload", granted=True)


@BLANK
@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_a_page_without_script_that_refreshes_itself_shows_its_file_again(ctl):
    path = ctl.instance.root / f"refreshes-{uuid.uuid4()}.html"
    path.write_text('<!doctype html><title>first</title><meta http-equiv="refresh" content="1">', encoding="utf-8")
    sid = _session(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, html=str(path)))
        _titled(ctl, sid, "first")
        path.write_text("<!doctype html><title>second</title>", encoding="utf-8")
        _titled(ctl, sid, "second")
    finally:
        ctl.request("session.close", sid)


@BLANK
@pytest.mark.covers("session.overlay.open", "session.overlay.reload", "field:tree.session.htmlOverlays")
def test_a_page_whose_file_is_gone_when_it_loads_itself_fails_until_the_file_is_back(ctl):
    path = ctl.instance.root / f"gone-{uuid.uuid4()}.html"
    path.write_text('<!doctype html><title>first</title><meta http-equiv="refresh" content="1">', encoding="utf-8")
    sid = _session(ctl)

    def failed(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        assert page["state"] == "failed" and page.get("error"), page
        return True

    try:
        assert_ok(ctl.request("session.overlay.open", sid, html=str(path)))
        _titled(ctl, sid, "first")
        path.unlink()
        ctl.wait_tree(failed, timeout=20.0)
        path.write_text("<!doctype html><title>second</title>", encoding="utf-8")
        assert_ok(ctl.request("session.overlay.reload", sid))
        _titled(ctl, sid, "second")
    finally:
        ctl.request("session.close", sid)
