"""Local document source paths and early CLI conflicts for image, Markdown and text overlays."""

import base64
import os
import sys
import uuid

import pytest
from agterm_conformance.match import assert_ok, find_session, sessions
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.vocabulary import foundation_resolved

pytestmark = pytest.mark.since("0.40.0")


@pytest.mark.covers("cli:session overlay open", "session.overlay.open")
@pytest.mark.parametrize("source,filename,contents,field", [
    ("--image", "image.png", base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="), "image"),
    ("--markdown", "notes.md", b"# Local document\n\n**markdown** text", "markdown"),
], ids=["image", "markdown"])
def test_cli_document_sources_resolve_relative_paths(cli, ctl, source, filename, contents, field):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    path = ctl.instance.home / f"document-{uuid.uuid4().hex}-{filename}"
    path.write_bytes(contents)
    try:
        result = cli("session", "overlay", "open", source, os.fspath(path.name), "--target", sid)
        assert (result.returncode, result.stderr) == (0, ""), (result.stdout, result.stderr)
        node = find_session(ctl.tree(), sid)
        overlay = node["htmlOverlays"][0]
        assert overlay[field] == os.fspath(path)
        assert not ({"file", "url", "image", "markdown"} - {field}) & overlay.keys()
    finally:
        assert_ok(ctl.request("session.close", sid))
        path.unlink(missing_ok=True)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("cli:session overlay open", "session.overlay.open")
def test_cli_markdown_page_with_navigation_opens_a_link_page(cli, ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    folder = ctl.instance.home / f"docs-{uuid.uuid4().hex}"
    (folder / "sub").mkdir(parents=True)
    (folder / "sub" / "guide.md").write_text("# Guide\n")
    readme = folder / "README.md"
    readme.write_text("# Readme\n\n[guide](sub/guide.md)\n")
    try:
        relative = os.path.join(folder.name, "README.md")
        result = cli("session", "overlay", "open", "--markdown", relative, "--navigation", "--target", sid)
        assert (result.returncode, result.stderr) == (0, ""), (result.stdout, result.stderr)
        overlay = find_session(ctl.tree(), sid)["htmlOverlays"][0]
        assert (overlay["markdown"], overlay.get("navigation")) == (os.fspath(readme), True), overlay
    finally:
        assert_ok(ctl.request("session.close", sid))


ONE_SOURCE = "provide exactly one of COMMAND, --html, --url, --image, --markdown, --text or --pdf"
PDF_OPTIONS = (
    "--pdf takes no --companion, --page, --block, --wait, --navigation, --js, --accept-files, --chromeless, --persistent, "
    "--browse or --cwd"
)
TEXT_OPTIONS = (
    "--text takes no --companion, --page, --block, --wait, --navigation, --js, --accept-files, --chromeless, --persistent, --browse or --cwd"
)


def _usage(result, message=None):
    assert (result.returncode, result.stdout) == (64, ""), result
    assert result.stderr.startswith(f"Error: {message}\n" if message else "Error: "), result.stderr
    assert f"\nUsage: {result.program} session overlay open " in result.stderr


@pytest.mark.covers("cli:session overlay open")
@pytest.mark.parametrize("source", ["--image", "--markdown", pytest.param("--text", marks=pytest.mark.since("0.41.0"))])
def test_cli_document_sources_reject_incompatible_flags_before_connecting(cli, source):
    flags = ["--companion", "--block", "--wait", "--navigation", "--js", "--chromeless", "--persistent", "--browse"]
    if source == "--markdown":
        # a markdown page follows links to markdown files in its folder, and can be a row of its own
        flags = [flag for flag in flags if flag not in ("--navigation", "--companion")]
    for flag in flags:
        _usage(cli("session", "overlay", "open", source, "local-file", flag))
    result = cli("session", "overlay", "open", "--image", "image.png", "--markdown", "doc.md")
    assert (result.returncode, result.stdout) == (64, ""), result
    assert ONE_SOURCE in result.stderr
    if source != "--text":
        return
    # --companion needs a page source first; every other page or program flag is refused by --text itself
    _usage(cli("session", "overlay", "open", "--text", "a.go", "--companion"),
           "--companion requires --html, --url or --markdown")
    for flag in [["--block"], ["--wait"], ["--navigation"], ["--js"], ["--chromeless"], ["--persistent"], ["--browse"],
                 ["--cwd", "/tmp"]]:
        _usage(cli("session", "overlay", "open", "--text", "a.go", *flag), TEXT_OPTIONS)
    for other in [["revdiff"], ["--html", "r.html"], ["--url", "http://localhost:1/"], ["--image", "a.png"],
                  ["--markdown", "r.md"]]:
        _usage(cli("session", "overlay", "open", *other, "--text", "a.go"), ONE_SOURCE)
    _usage(cli("session", "overlay", "open", "--text", "a.go", "--line", "0"), "--line must be 1 or more")
    _usage(cli("session", "overlay", "open", "revdiff", "--line", "3"), "--line requires --text")
    _usage(cli("session", "overlay", "open", "--line", "3", "--markdown", "r.md"), "--line requires --text")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:session overlay open")
@pytest.mark.parametrize(
    ("args", "message"),
    [
        (["--html", "r.html"], "--accept-files requires --js"),
        (["--url", "http://localhost:1/", "--js"], "--accept-files requires --html"),
        (["revdiff"], "--accept-files requires --html"),
    ],
)
def test_cli_accept_files_requires_a_scripted_file_page(cli, args, message):
    _usage(cli("session", "overlay", "open", *args, "--accept-files"), message)


test_cli_accept_files_requires_a_scripted_file_page_below_the_level = ported_ahead(
    test_cli_accept_files_requires_a_scripted_file_page
)


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:session overlay open")
def test_cli_pdf_source_refuses_page_options_and_other_sources_before_connecting(cli):
    for flag in [["--block"], ["--wait"], ["--navigation"], ["--js"], ["--accept-files"], ["--chromeless"],
                 ["--persistent"], ["--browse"], ["--cwd", "/tmp"]]:
        _usage(cli("session", "overlay", "open", "--pdf", "a.pdf", *flag), PDF_OPTIONS)
    for other in [["revdiff"], ["--html", "r.html"], ["--url", "http://localhost:1/"], ["--image", "a.png"],
                  ["--markdown", "r.md"], ["--text", "a.go"]]:
        _usage(cli("session", "overlay", "open", *other, "--pdf", "a.pdf"), ONE_SOURCE)
    _usage(cli("session", "overlay", "open", "--pdf", "a.pdf", "--line", "3"), "--line requires --text")
    _usage(cli("session", "overlay", "open", "--pdf", "/dev/fd/63"),
           "--pdf /dev/fd/63 names a process-local file descriptor. Pass a named file.")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("cli:session overlay open", "session.overlay.open")
def test_cli_pdf_source_resolves_a_relative_path(cli, ctl):
    path = ctl.instance.home / f"document-{uuid.uuid4().hex}.pdf"
    path.write_bytes(b"%PDF-1.7\n")
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        result = cli("session", "overlay", "open", "--pdf", path.name, "--target", sid)
        assert (result.returncode, result.stderr) == (0, ""), (result.stdout, result.stderr)
        assert find_session(ctl.tree(), sid)["htmlOverlays"][0]["pdf"] == os.fspath(path)
    finally:
        assert_ok(ctl.request("session.close", sid))
        path.unlink(missing_ok=True)


@pytest.mark.since("0.47.1")
@pytest.mark.covers("cli:session overlay open", "session.page", "session.companion.page")
@pytest.mark.parametrize("flag", ["--page", "--companion"])
def test_cli_opens_a_markdown_file_as_a_page_row(cli, ctl, flag):
    path = ctl.instance.home / f"document-{uuid.uuid4().hex}.md"
    path.write_text("# Notes\n", encoding="utf-8")
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        result = cli("session", "overlay", "open", "--markdown", path.name, flag, "--target", sid)
        assert (result.returncode, result.stderr) == (0, ""), (result.stdout, result.stderr)
        (row,) = [node for node in sessions(ctl.tree()) if node["name"] == path.name]
        assert row["htmlOverlays"][0]["markdown"] == os.fspath(path)
        assert row.get("parent") == (sid if flag == "--companion" else None)
        assert_ok(ctl.request("session.close", row["id"]))
    finally:
        assert_ok(ctl.request("session.close", sid))
        path.unlink(missing_ok=True)


test_cli_opens_a_markdown_file_as_a_page_row_below_the_level = ported_ahead(
    test_cli_opens_a_markdown_file_as_a_page_row
)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:session overlay open")
@pytest.mark.parametrize("source", ["--html", "--image", "--markdown", "--text"])
def test_cli_page_sources_refuse_a_shell_descriptor_path_before_connecting(cli, source):
    hint = ", or use zsh =(...) with --block for self-contained HTML" if source == "--html" else ""
    _usage(cli("session", "overlay", "open", source, "/dev/fd/63"),
           f"{source} /dev/fd/63 names a process-local file descriptor. Pass a named file{hint}.")


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:session overlay open", "session.overlay.open")
def test_cli_a_path_only_resembling_a_descriptor_is_sent(cli, ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        for path in ["/dev/fd/x", "/dev/fdx/1", "/tmp/dev/fd/3"]:
            result = cli("session", "overlay", "open", "--text", path, "--target", sid)
            assert (result.returncode, result.stdout) == (1, ""), result
            assert result.stderr.startswith("error: session.overlay.open: "), result.stderr
            assert "process-local file descriptor" not in result.stderr, result.stderr
    finally:
        assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.41.0")
@pytest.mark.covers("cli:session overlay open", "session.overlay.open")
def test_cli_text_source_is_taken_literally(cli, ctl):
    folder = ctl.instance.home / f"text-{uuid.uuid4().hex}"
    (folder / "nested").mkdir(parents=True)
    source = folder / "a.go"
    source.write_text("".join(f"line {n}\n" for n in range(1, 21)), encoding="utf-8")
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    try:
        # FILE is never parsed as path:line: `a.go:12` names a file whose type is no text page
        result = cli("session", "overlay", "open", "--text", f"{folder.name}/a.go:12", "--target", sid)
        assert (result.returncode, result.stdout, result.stderr) == (
            1, "", "error: session.overlay.open: --text must be a source, config, text or log file\n"), result
        assert "htmlOverlays" not in find_session(ctl.tree(), sid)
        # a relative FILE is resolved against the working directory and standardized before it is sent
        result = cli("session", "overlay", "open", "--text", f"{folder.name}/nested/../absent.go", "--target", sid)
        # joined to the working directory as getcwd() names it (macOS's /tmp as /private/tmp), which Foundation's
        # standardizing shortens only to a path that exists
        cwd = os.path.realpath(folder) if sys.platform == "darwin" else os.fspath(folder)
        absent = foundation_resolved(os.path.join(cwd, "absent.go"))
        assert (result.returncode, result.stdout, result.stderr) == (
            1, "", f"error: session.overlay.open: unreadable text file: {absent}\n"), result
        result = cli("session", "overlay", "open", "--text", f"{folder.name}/a.go", "--line", "7", "--target", sid)
        assert (result.returncode, result.stderr) == (0, ""), (result.stdout, result.stderr)
        overlay = find_session(ctl.tree(), sid)["htmlOverlays"][0]
        assert overlay["text"] == {"file": os.fspath(source), "language": "go", "line": 7}, overlay
        assert not {"file", "url", "image", "markdown"} & overlay.keys()
    finally:
        assert_ok(ctl.request("session.close", sid))
