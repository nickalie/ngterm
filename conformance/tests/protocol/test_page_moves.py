"""A page that moves to the text address of a page, the address ngterm gives an HTML file without a grant: only the page
that shows the file has that address. A move from any other page is refused, and the page stays."""

import json
import sys
import uuid
from http.server import BaseHTTPRequestHandler

import pytest
from agterm_conformance.loopback import serve
from agterm_conformance.match import assert_ok, find_session

ADDRESS = "https://ngterm-text.{}/" if sys.platform == "win32" else "ngterm-text://{}/"
WAYS = {
    "address": "location.href = to;",
    "click": "const link = document.createElement('a'); link.href = to; document.body.append(link); link.click();",
    "form": "const form = document.createElement('form'); form.action = to; document.body.append(form); form.submit();",
}
MOVES = """<!doctype html><title>moves</title><body><script>
const pause = (time) => new Promise((done) => setTimeout(done, time));
onload = async () => {
  await pause(300);
  for (const to of TARGETS) { WAY await pause(500); }
  document.title = "stayed";
};
</script>"""


def _shows(ctl, sid, title):
    def shown(tree):
        (page,) = find_session(tree, sid)["htmlOverlays"]
        assert page["state"] == "loaded" and page.get("title") == title, page
        return True

    shown.__qualname__ = f"the page {title!r}"
    ctl.wait_tree(shown, timeout=20.0)


def _open(ctl, **args):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    page = assert_ok(ctl.request("session.overlay.open", sid, javascript=True, **args))["pageID"]
    return sid, page.lower()


@pytest.mark.covers("session.overlay.open", "session.overlay.reload", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("way", list(WAYS))
@pytest.mark.parametrize("kind", ["file", "granted", "url"])
def test_a_page_that_moves_to_a_text_address_not_its_own_stays(ctl, kind, way):
    folder = ctl.instance.root / f"moves-{uuid.uuid4()}"
    folder.mkdir()
    path, other = folder / "page.html", folder / "other.html"
    path.write_text("<!doctype html><title>first</title>", encoding="utf-8")
    other.write_text("<!doctype html><title>other</title>", encoding="utf-8")

    class Site(BaseHTTPRequestHandler):
        def do_GET(self):
            body = path.read_bytes()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    opened = []
    with serve(Site) as server:
        args = {
            "file": {"html": str(path)},
            "granted": {"html": str(path), "cwd": str(folder)},
            "url": {"url": f"http://127.0.0.1:{server.server_port}/"},
        }[kind]
        try:
            other_sid, other_page = _open(ctl, html=str(other))
            opened.append(other_sid)
            sid, page = _open(ctl, **args)
            opened.append(sid)
            _shows(ctl, sid, "first")
            targets = [ADDRESS.format(each) for each in ([other_page] if kind == "file" else [other_page, page])]
            path.write_text(MOVES.replace("TARGETS", json.dumps(targets)).replace("WAY", WAYS[way]), encoding="utf-8")
            assert_ok(ctl.request("session.overlay.reload", sid))
            _shows(ctl, sid, "stayed")
        finally:
            for each in opened:
                ctl.request("session.close", each)
