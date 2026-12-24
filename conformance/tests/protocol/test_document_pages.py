"""Local raster/Markdown/text overlays have source-specific permissions and reload their original document; a Markdown
file is a page row too."""

import base64
import os
import uuid

import pytest
from agterm_conformance.match import assert_absent, assert_error, assert_ok, assert_subset, find_session, session_ids
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.vocabulary import foundation_resolved

pytestmark = pytest.mark.since("0.40.0")

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _page(ctl, sid, state="loaded"):
    def ready(tree):
        pages = find_session(tree, sid).get("htmlOverlays", [])
        assert len(pages) == 1 and pages[0]["state"] == state, pages
        return pages[0]
    tree = ctl.wait_tree(ready)
    return find_session(tree, sid)["htmlOverlays"][0]


@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_image_page_reads_back_its_source(ctl):
    path = ctl.instance.root / "tiny.PNG"
    path.write_bytes(PNG)
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, image=str(path)))
        page = _page(ctl, sid)
        assert_subset(page, {"image": str(path), "javascript": False})
        assert_absent(page, "file", "url", "markdown", "document", "cwd")
        assert find_session(ctl.tree(), sid)["overlaySizePercent"] == 95
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("session.overlay.open", "session.overlay.reload", "field:tree.session.htmlOverlays")
def test_markdown_page_reads_back_its_source(ctl):
    path = ctl.instance.root / "notes.md"
    path.write_text("# Rendered Heading\n\nsome *text*\n", encoding="utf-8")
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, markdownFile=str(path)))
        page = _page(ctl, sid)
        assert_subset(page, {"markdown": str(path), "javascript": False})
        assert_absent(page, "file", "url", "image", "document", "cwd")
        # Reload current is still the authored Markdown file, even though its generated page is about:blank.
        path.write_text("# Rewritten Heading\n", encoding="utf-8")
        assert_ok(ctl.request("session.overlay.reload", sid, current=True))
        assert _page(ctl, sid)["markdown"] == str(path)
        assert_error(ctl.request("session.overlay.navigate", sid, to="browser"),
                     "a markdown page opens only in its overlay")
        assert_error(ctl.request("session.overlay.navigate", sid, to="finder"),
                     "show in Finder requires a file page")
    finally:
        ctl.request("session.close", sid)


ONE_SOURCE = "session.overlay.open takes one of a command, --html, --url, --image, --markdown, --text or --pdf"
MARKDOWN_OPTIONS = "session.overlay.open: --markdown takes no --wait, --cwd, --js, --accept-files, --chromeless, --persistent or --browse"
KINDS = {"image": ("image", "x.png"), "markdownFile": ("markdown", "x.md"), "textFile": ("text", "x.go")}
TYPES = {
    "image": "a png, jpg, jpeg, gif or webp file",
    "markdownFile": "a .md or .markdown file",
    "textFile": "a source, config, text or log file",
}


@pytest.mark.covers("session.overlay.open")
@pytest.mark.parametrize("source", ["image", "markdownFile", pytest.param("textFile", marks=pytest.mark.since("0.41.0"))])
def test_document_open_refusals(ctl, source):
    kind, filename = KINDS[source]
    path = str(ctl.instance.root / filename)
    source_args = {source: path}
    assert_error(ctl.request("session.overlay.open", "missing", **source_args, html=path), ONE_SOURCE)
    if source != "textFile":
        # a text file beside another local source is a second source too
        text = str(ctl.instance.root / "x.go")
        assert_error(ctl.request("session.overlay.open", "missing", **source_args, textFile=text), ONE_SOURCE)
    # a markdown page takes --navigation: it follows links to markdown files in its folder
    markdown = source == "markdownFile"
    flags = ("wait", "javascript", "chromeless", "persistent", "browse") if markdown else (
        "wait", "navigation", "javascript", "chromeless", "persistent", "browse")
    refusal = (MARKDOWN_OPTIONS if markdown else
               f"session.overlay.open: --{kind} takes no --wait, --cwd, --navigation, --js, --accept-files, --chromeless, --persistent or --browse")
    for flag in flags:
        assert_error(ctl.request("session.overlay.open", "missing", **source_args, **{flag: True}), refusal)
    assert_error(ctl.request("session.overlay.open", "missing", **{source: "relative"}),
                 f"session.overlay.open: --{kind} must be an absolute path")
    # a text path is taken literally: a `:line` suffix is part of its name, and no source, config, text or log type
    ineligible = ["x.svg", "x.md", "x.html", "a.go:12"] if source == "textFile" else ["x.svg"]
    for name in ineligible:
        assert_error(ctl.request("session.overlay.open", "missing", **{source: str(ctl.instance.root / name)}),
                     f"session.overlay.open: --{kind} must be {TYPES[source]}")


def _readme(folder):
    """A README in `folder` linking to a guide below it, and its path."""
    (folder / "sub").mkdir(parents=True, exist_ok=True)
    (folder / "sub" / "guide.md").write_text("# Guide\n", encoding="utf-8")
    readme = folder / "README.md"
    readme.write_text("# Readme\n\n[guide](sub/guide.md)\n", encoding="utf-8")
    return readme


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.navigate", "session.overlay.reload",
                    "field:tree.session.htmlOverlays")
def test_a_markdown_page_with_navigation_reads_back_its_link_page(ctl):
    readme = _readme(ctl.instance.root / f"docs-{uuid.uuid4().hex}")
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, markdownFile=str(readme), navigation=True))
        page = _page(ctl, sid)
        assert_subset(page, {"markdown": str(readme), "navigation": True, "canGoBack": False, "canGoForward": False})
        assert foundation_resolved(page["page"]) == foundation_resolved(os.path.realpath(readme)), page
        assert_error(ctl.request("session.overlay.navigate", sid, to="back"), "no page to go back to")
        assert_error(ctl.request("session.overlay.navigate", sid, to="browser"),
                     "a markdown page opens only in its overlay")
        assert_ok(ctl.request("session.overlay.reload", sid, current=True))
        assert_subset(_page(ctl, sid), {"markdown": str(readme), "navigation": True})
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.reload", "theme.set", "field:tree.session.htmlOverlays")
def test_a_markdown_link_page_keeps_its_navigation_across_a_theme_change_and_a_reload(ctl):
    readme = _readme(ctl.instance.root / f"docs-{uuid.uuid4().hex}")
    found = assert_ok(ctl.request("theme.list"))
    sid = _new(ctl)
    expected = {"markdown": str(readme), "navigation": True, "canGoBack": False, "canGoForward": False}
    try:
        assert_ok(ctl.request("session.overlay.open", sid, markdownFile=str(readme), navigation=True))
        _page(ctl, sid)
        other = next(name for name in found["themes"] if name != found.get("theme"))
        assert_ok(ctl.request("theme.set", name=other, dark="none"))
        # the theme's own reload changes nothing the tree shows; a reload clears the page and waits for a new load
        assert_ok(ctl.request("session.overlay.reload", sid))
        page = _page(ctl, sid)
        assert_subset(page, expected)
        assert foundation_resolved(page["page"]) == foundation_resolved(os.path.realpath(readme)), page
    finally:
        ctl.request("session.close", sid)
        if found.get("sync"):
            ctl.request("theme.set", light=found["light"], dark=found["dark"])
        elif found.get("theme"):
            ctl.request("theme.set", name=found["theme"], dark="none")
        else:
            ctl.request("theme.set")


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_a_markdown_file_in_the_home_folder_opens_without_navigation(ctl):
    readme = ctl.instance.home / f"home-{uuid.uuid4().hex}.md"
    readme.write_text("# Home\n\n[guide](sub/guide.md)\n", encoding="utf-8")
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, markdownFile=str(readme), navigation=True))
        page = _page(ctl, sid)
        assert page["markdown"] == str(readme)
        assert_absent(page, "navigation")
    finally:
        ctl.request("session.close", sid)
        readme.unlink(missing_ok=True)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.open")
def test_a_markdown_page_takes_navigation_and_no_other_page_flag(ctl):
    path = str(ctl.instance.root / "x.md")
    for flag in ("wait", "javascript", "chromeless", "persistent", "browse"):
        assert_error(ctl.request("session.overlay.open", "missing", markdownFile=path, navigation=True, **{flag: True}),
                     MARKDOWN_OPTIONS)
    assert_error(ctl.request("session.overlay.open", "missing", markdownFile=path, navigation=True),
                 "no such session: missing")


TEXT_OPTIONS = "session.overlay.open: --text takes no --wait, --cwd, --navigation, --js, --accept-files, --chromeless, --persistent or --browse"
LINE_WITHOUT_TEXT = "session.overlay.open: --line requires --text"
LINE_NOT_POSITIVE = "session.overlay.open: --line must be 1 or more"


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.reload", "session.overlay.navigate",
                    "field:tree.session.htmlOverlays")
def test_text_page_reads_back_its_source(ctl):
    path = ctl.instance.root / "main.go"
    path.write_text("package main\n\n// the third line\nfunc main() {}\n", encoding="utf-8")
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, textFile=str(path), line=3))
        page = _page(ctl, sid)
        assert page["text"] == {"file": str(path), "language": "go", "line": 3}, page
        assert page["javascript"] is False
        assert_absent(page, "file", "url", "image", "markdown", "document", "cwd")
        assert_error(ctl.request("session.overlay.navigate", sid, to="browser"),
                     "a text page opens only in its overlay")
        assert_error(ctl.request("session.overlay.navigate", sid, to="finder"),
                     "show in Finder requires a file page")
        # Reload current is still the text file at its requested line, though its generated page is about:blank.
        path.write_text("package main\n\n// a rewritten third line\n", encoding="utf-8")
        assert_ok(ctl.request("session.overlay.reload", sid, current=True))
        assert _page(ctl, sid)["text"] == {"file": str(path), "language": "go", "line": 3}
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.open")
def test_text_open_line_and_file_refusals(ctl):
    root = ctl.instance.root
    go = str(root / "x.go")
    # --line without --text is refused first, ahead of every other source's own checks
    for args in [{}, {"command": "cat"}, {"image": "relative", "wait": True}, {"markdownFile": str(root / "x.md")},
                 {"html": str(root / "x.html"), "url": "http://localhost:1/"}]:
        assert_error(ctl.request("session.overlay.open", "missing", line=4, **args), LINE_WITHOUT_TEXT)
    for line in (0, -1):
        assert_error(ctl.request("session.overlay.open", "missing", textFile=go, line=line), LINE_NOT_POSITIVE)
    # the options and the path come before the line, the line before the file's type
    assert_error(ctl.request("session.overlay.open", "missing", textFile=go, line=0, wait=True), TEXT_OPTIONS)
    assert_error(ctl.request("session.overlay.open", "missing", textFile="x.go", line=0),
                 "session.overlay.open: --text must be an absolute path")
    assert_error(ctl.request("session.overlay.open", "missing", textFile=str(root / "x.svg"), line=0), LINE_NOT_POSITIVE)
    assert_error(ctl.request("session.overlay.open", "missing", textFile=go, cwd=str(root)), TEXT_OPTIONS)
    for source in ("command", "url"):
        value = "cat" if source == "command" else "http://localhost:1/"
        assert_error(ctl.request("session.overlay.open", "missing", textFile=go, **{source: value}), ONE_SOURCE)

    # The app reads the file before it opens anything: a missing, oversized or binary file opens no page.
    missing = root / "missing.go"
    folder = root / "sub.txt"
    folder.mkdir(exist_ok=True)
    big = root / "big.log"
    with big.open("wb") as handle:
        handle.truncate((4 << 20) + 1)
    nul = root / "nul.txt"
    nul.write_bytes(b"a\x00b")
    invalid = root / "bad.txt"
    invalid.write_bytes(b"\xff\xfea")
    sid = _new(ctl)
    try:
        for path, error in [
            (missing, "unreadable text file: {}"),
            (folder, "unreadable text file: {}"),
            (big, "text file too large (over 4 MB): {}"),
            (nul, "not a UTF-8 text file: {}"),
            (invalid, "not a UTF-8 text file: {}"),
        ]:
            assert_error(ctl.request("session.overlay.open", sid, textFile=str(path), line=2),
                         "session.overlay.open: " + error.format(path))
            assert "htmlOverlays" not in find_session(ctl.tree(), sid), path
    finally:
        ctl.request("session.close", sid)


@pytest.mark.covers("session.companion.page", "session.overlay.open")
def test_local_document_pages_are_not_remote_pages(ctl):
    # The public companion seam refuses these source kinds before target discovery; they cannot become remote pages.
    for source, filename in [("image", "x.png"), ("textFile", "x.go")]:
        assert_error(ctl.request("session.companion.page", "missing", **{source: str(ctl.instance.root / filename)}),
                     "a page companion needs --html, --url or --markdown")


@pytest.mark.since("0.47.1")
@pytest.mark.covers("session.companion.page", "session.page", "session.overlay.reload",
                    "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("command", ["session.page", "session.companion.page"])
def test_a_markdown_file_opens_as_a_page_row(ctl, command):
    folder = ctl.instance.root / command
    folder.mkdir()
    path = folder / "notes.md"
    path.write_text("# Notes\n\n[guide](guide.md)\n", encoding="utf-8")
    sid = _new(ctl)
    try:
        opened = assert_ok(ctl.request(command, sid, markdownFile=str(path), navigation=True))
        row = opened["id"]
        page = _page(ctl, row)
        assert_subset(page, {"id": opened["pageID"], "markdown": str(path), "navigation": True, "javascript": False})
        assert_absent(page, "file", "url", "cwd")
        assert_subset(find_session(ctl.tree(), row), {"content": "page", "name": "notes.md"})
        assert find_session(ctl.tree(), row).get("parent") == (sid if command == "session.companion.page" else None)
        assert_ok(ctl.request("session.close", row))
        # a reload reads the file again; a page with navigation keeps the file it shows when that fails
        row = assert_ok(ctl.request(command, sid, markdownFile=str(path)))["id"]
        _page(ctl, row)
        path.unlink()
        assert_ok(ctl.request("session.overlay.reload", row))
        _page(ctl, row, state="failed")
        path.write_text("# Again\n", encoding="utf-8")
        assert_ok(ctl.request("session.overlay.reload", row))
        _page(ctl, row)
        assert_ok(ctl.request("session.close", row))
    finally:
        ctl.request("session.close", sid)


test_a_markdown_file_opens_as_a_page_row_below_the_level = ported_ahead(test_a_markdown_file_opens_as_a_page_row)


@pytest.mark.since("0.47.1")
@pytest.mark.covers("session.companion.page", "session.page")
@pytest.mark.parametrize("command", ["session.page", "session.companion.page"])
def test_a_markdown_page_row_refusals(ctl, command):
    sid = _new(ctl)
    try:
        before = ctl.tree()
        missing = str(ctl.instance.root / "missing.md")
        assert_error(ctl.request(command, sid, markdownFile=missing),
                     f"session.overlay.open: unreadable markdown file: {missing}")
        assert_error(ctl.request(command, sid, markdownFile=missing, javascript=True), MARKDOWN_OPTIONS)
        assert_error(ctl.request(command, sid, markdownFile="notes.md"),
                     "session.overlay.open: --markdown must be an absolute path")
        assert session_ids(ctl.tree()) == session_ids(before)
    finally:
        ctl.request("session.close", sid)


test_a_markdown_page_row_refusals_below_the_level = ported_ahead(test_a_markdown_page_row_refusals)


PDF_OPTIONS = ("session.overlay.open: --pdf takes no --wait, --cwd, --navigation, --js, --accept-files, --chromeless, "
               "--persistent or --browse")
PDF_CAP = 64 << 20


def _pdf(path):
    """A one-page PDF at `path` with the words `pdf page` on it."""
    content = b"BT /F1 24 Tf 40 120 Td (pdf page) Tj ET"
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R"
        b" /Resources << /Font << /F1 5 0 R >> >> >>",
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(content), content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    data, offsets = b"%PDF-1.7\n", []
    for number, body in enumerate(objects, start=1):
        offsets.append(len(data))
        data += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    table = len(data)
    data += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    data += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    data += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, table)
    path.write_bytes(data)
    return path


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.reload", "session.overlay.navigate",
                    "field:tree.session.htmlOverlays")
def test_pdf_page_reads_back_its_source(ctl):
    path = _pdf(ctl.instance.root / "paper.PDF")
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.overlay.open", sid, pdf=str(path)))
        page = _page(ctl, sid)
        assert_subset(page, {"pdf": str(path), "javascript": False})
        assert_absent(page, "file", "url", "image", "markdown", "text", "document", "cwd")
        assert_error(ctl.request("session.overlay.navigate", sid, to="browser"), "a pdf page opens only in its overlay")
        assert_error(ctl.request("session.overlay.navigate", sid, to="finder"), "show in Finder requires a file page")
        # both reloads read the file again: its address serves the bytes one time
        for current in (True, False):
            assert_ok(ctl.request("session.overlay.reload", sid, current=current))
            assert _page(ctl, sid)["pdf"] == str(path)
        path.write_bytes(b"no longer a pdf")
        assert_ok(ctl.request("session.overlay.reload", sid))
        assert _page(ctl, sid, state="failed")["error"] == f"not a pdf file: {path}"
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open")
def test_pdf_open_refusals(ctl):
    root = ctl.instance.root
    pdf = str(root / "x.pdf")
    for other in ({"command": "cat"}, {"html": pdf}, {"url": "http://localhost:1/"}, {"image": pdf},
                  {"markdownFile": pdf}, {"textFile": pdf}):
        assert_error(ctl.request("session.overlay.open", "missing", pdf=pdf, **other), ONE_SOURCE)
    for flag in ("wait", "navigation", "javascript", "acceptFiles", "chromeless", "persistent", "browse"):
        assert_error(ctl.request("session.overlay.open", "missing", pdf=pdf, **{flag: True}), PDF_OPTIONS)
    assert_error(ctl.request("session.overlay.open", "missing", pdf=pdf, cwd=str(root)), PDF_OPTIONS)
    assert_error(ctl.request("session.overlay.open", "missing", pdf=pdf, line=3), LINE_WITHOUT_TEXT)
    assert_error(ctl.request("session.overlay.open", "missing", pdf="x.pdf"),
                 "session.overlay.open: --pdf must be an absolute path")
    for name in ("x.txt", "x.pdf.txt", "pdf"):
        assert_error(ctl.request("session.overlay.open", "missing", pdf=str(root / name)),
                     "session.overlay.open: --pdf must be a .pdf file")
    assert_error(ctl.request("session.companion.page", "missing", pdf=pdf),
                 "a page companion needs --html, --url or --markdown")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("session.overlay.open")
def test_a_file_that_is_no_pdf_opens_no_page(ctl):
    root = ctl.instance.root
    fake = root / "fake.pdf"
    fake.write_bytes(b"<html>%PDF-1.7</html>")
    big = root / "big.pdf"
    with big.open("wb") as handle:
        handle.write(b"%PDF-1.7\n")
        handle.truncate(PDF_CAP + 1)
    folder = root / "folder.pdf"
    folder.mkdir(exist_ok=True)
    sid = _new(ctl)
    try:
        for path, reason in [(root / "missing.pdf", "unreadable pdf file"), (folder, "unreadable pdf file"),
                             (fake, "not a pdf file"), (big, "pdf file too large (over 64 MB)")]:
            assert_error(ctl.request("session.overlay.open", sid, pdf=str(path)),
                         f"session.overlay.open: {reason}: {path}")
            assert "htmlOverlays" not in find_session(ctl.tree(), sid), path
    finally:
        ctl.request("session.close", sid)
