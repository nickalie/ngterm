"""The pages open in overlay slots, which a relaunch opens again (upstream's overlays end with the app). Each test starts
its own instance through the `launch` fixture."""

import base64
import json

import pytest
from agterm_conformance.match import assert_absent, assert_ok, assert_subset, find_session

pytestmark = pytest.mark.requires("pages-survive", reason="upstream's overlay pages end with the app")

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
# No server listens there: the page fails to load, and a restore opens it all the same.
URL = "http://127.0.0.1:9/app"


def _new(ctl, name):
    sid = assert_ok(ctl.request("session.new", name=name))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _pages(ctl, sid, count=1):
    """The session's pages by slot, once there are `count` and none loads."""

    def settled(tree):
        pages = find_session(tree, sid).get("htmlOverlays", [])
        assert len(pages) == count and all(page["state"] != "loading" for page in pages), pages
        return True

    node = find_session(ctl.wait_tree(settled), sid)
    return {page.get("pane"): page for page in node["htmlOverlays"]}


def _file(folder, name, text):
    path = folder / name
    path.write_text(text, encoding="utf-8")
    return str(path)


@pytest.mark.covers("behavior:restore.relaunch-keeps-layout", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_every_kind_of_page_opens_again_in_its_slot_after_a_relaunch(launch):
    ctl = launch()
    folder = ctl.instance.root / "pages"
    folder.mkdir()
    image = folder / "tiny.png"
    image.write_bytes(PNG)
    readme = _file(folder, "README.md", "# Readme\n\n[guide](guide.md)\n")
    _file(folder, "guide.md", "# Guide\n")
    code = _file(folder, "main.go", "package main\n\nfunc main() {}\n")
    log = _file(folder, "app.log", "one\ntwo\nthree\n")
    page = _file(folder, "page.html", "<!doctype html><title>Page</title><p>page</p>")
    opened = {
        "image": ({"image": str(image), "sizePercent": 60, "color": "#102030"}, {"image": str(image)}),
        "markdown": (
            {"markdownFile": readme, "navigation": True},
            {"markdown": readme, "navigation": True, "javascript": False},
        ),
        "url": ({"url": URL, "javascript": True, "persistent": True}, {"url": URL, "javascript": True, "persistent": True}),
        "file": ({"html": page, "cwd": str(folder), "navigation": True}, {"file": page, "cwd": str(folder), "navigation": True}),
    }
    sessions = {}
    for name, (args, shown) in opened.items():
        sid = sessions[name] = _new(ctl, name)
        assert_ok(ctl.request("session.overlay.open", sid, **args))
        assert_subset(_pages(ctl, sid)[None], shown)
    assert_ok(ctl.request("session.overlay.hide", sessions["file"]))
    split = _new(ctl, "split")
    assert_ok(ctl.request("session.split", split, mode="on"))
    ctl.wait_mounted(split, "right")
    assert_ok(ctl.request("session.overlay.open", split, pane="left", textFile=code, line=3))
    assert_ok(ctl.request("session.overlay.open", split, pane="right", textFile=log, tail=2, followFile=True))
    before = _pages(ctl, split, 2)
    # a structural change after the opens, so the saved layout is current when the run ends
    assert_ok(ctl.request("workspace.new", name="saved", collapsed=True))

    ctl = launch.relaunch(ctl)

    for name, (_, shown) in opened.items():
        node = _pages(ctl, sessions[name])[None]
        assert_subset(node, shown)
        assert node.get("hidden") is (True if name == "file" else None), node
    tree = ctl.tree()
    assert find_session(tree, sessions["image"])["overlaySizePercent"] == 60
    assert_absent(find_session(tree, sessions["url"]), "overlaySizePercent")
    after = _pages(ctl, split, 2)
    assert after["left"]["text"] == {"file": code, "language": "go", "line": 3}
    assert_subset(after["right"]["text"], {"file": log, "tail": 2, "following": True, "lines": 2})
    # each is a new page: an outcome of the old id is never met again
    assert after["left"]["id"] != before["left"]["id"]


def _saved_page(slot="session", **source):
    flags = {key: source.pop(key) for key in ("persistent", "browse", "chromeless", "navigation", "javascript") if key in source}
    return {"slot": slot, "source": source, **flags}


@pytest.mark.covers("behavior:restore.relaunch-keeps-layout", "field:tree.session.htmlOverlays")
def test_a_saved_page_that_no_longer_checks_out_is_not_opened(launch):
    """Each session's window file names one page that `session.overlay.open` would refuse now: the session comes back
    without it. The last session shows that a page of the same file does open."""
    ctl = launch()
    folder = ctl.instance.root
    log = _file(folder, "kept.log", "one\n")
    note = _file(folder, "kept.md", "# Kept\n")
    page = _file(folder, "kept.html", "<!doctype html><p>kept</p>")
    gone = str(folder / "gone")
    saved = {
        "image-gone": _saved_page(kind="image", path=f"{gone}.png"),
        "markdown-gone": _saved_page(kind="markdown", path=f"{gone}.md"),
        "text-gone": _saved_page(kind="text", path=f"{gone}.log"),
        "file-gone": _saved_page(kind="file", path=f"{gone}.html"),
        "document-gone": _saved_page(kind="document", path=f"{gone}.html"),
        "no-image": _saved_page(kind="image", path=note),
        "markdown-scripts": _saved_page(kind="markdown", path=note, javascript=True),
        "line-zero": _saved_page(kind="text", path=log, line=0),
        "line-and-tail": _saved_page(kind="text", path=log, line=1, tail=5),
        "tail-zero": _saved_page(kind="text", path=log, tail=0),
        "persistent-file": _saved_page(kind="file", path=page, persistent=True),
        "no-web-address": _saved_page(kind="url", url="ftp://127.0.0.1/x"),
        "chromeless-remote": _saved_page(kind="url", url="https://example.invalid/", chromeless=True),
        "no-split": _saved_page("right", kind="document", path=page),
        "kept": _saved_page("left", kind="document", path=page),
    }
    sessions = {name: assert_ok(ctl.request("session.new", name=name))["id"] for name in saved}

    def write_pages():
        (path,) = (ctl.instance.state_dir / "windows").glob("*.json")
        window = json.loads(path.read_text(encoding="utf-8"))
        found = 0
        for workspace in window["workspaces"]:
            for session in workspace["sessions"]:
                if session.get("customName") in saved:
                    session["pages"] = [saved[session["customName"]]]
                    found += 1
        assert found == len(saved)
        path.write_text(json.dumps(window), encoding="utf-8")

    ctl = launch.relaunch(ctl, between=write_pages)
    assert _pages(ctl, sessions.pop("kept"))["left"]["document"] == page
    tree = ctl.tree()
    opened = {name: pages for name, sid in sessions.items() if (pages := find_session(tree, sid).get("htmlOverlays"))}
    assert opened == {}
