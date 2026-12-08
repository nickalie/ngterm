"""`session.paste.text` (CLI `session paste --stdin`, upstream #1091): the text goes into a pane as a paste and never
through the clipboard. A program with bracketed paste on gets it framed, the paste encoder replaces ESC and the
other control bytes, so the text cannot close the frame, and `--pane-id` reaches the split and the scratch.
A page session and ngterm-headless refuse it; a desktop that shows a headless origin's session pastes into it through its
own terminal. The module shares one instance; every test closes the sessions it opens."""

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session
from agterm_conformance.plugin import Ctl
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.remote_origin import ssh_bound_request

# `stty raw -echo` keeps the pty from echoing or translating, and `cat -v` shows what the program read: ESC as `^[`,
# CR as `^M`. The marker is split in the typed line, so only the program's output matches it.
READER = "{mode}stty raw -echo; printf 'RE''ADY\\r\\n'; exec cat -v\n"
BRACKETED = "printf '\\033[?2004h'; "
OVER_SSH = 60.0
HEADLESS = pytest.param(
    "headless",
    marks=pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
)


@pytest.fixture
def opened(ctl):
    sids = []
    yield sids
    for sid in sids:
        ctl.request("session.close", sid)


@pytest.fixture
def fresh(ctl, opened):
    sid = assert_ok(ctl.request("session.new"))["id"]
    opened.append(sid)
    ctl.wait_mounted(sid, "left")
    return sid


def _pane_id(ctl, sid, kind):
    (surface,) = [node for node in find_session(ctl.tree(), sid)["surfaces"] if node["kind"] == kind]
    return surface["paneID"]


@pytest.mark.since("0.45.0")
@pytest.mark.requires("posix-shell", reason="the reader is /bin/sh input")
@pytest.mark.covers("session.paste.text", "field:result.id")
@pytest.mark.parametrize(
    ("mode", "shown"),
    [
        (BRACKETED, r"\^\[\[200~a \[201~b\n\s*c\^\[\[201~"),
        ("", r"a \[201~b\^Mc"),
    ],
    ids=["bracketed", "plain"],
)
def test_a_text_paste_is_framed_only_when_the_program_asked_and_cannot_close_the_frame(ctl, fresh, mode, shown):
    assert_ok(ctl.request("session.type", fresh, text=READER.format(mode=mode)))
    ctl.wait_text(fresh, r"(?m)^READY")
    assert assert_ok(ctl.request("session.paste.text", fresh, text="a\x1b[201~b\nc")) == {"id": fresh}
    ctl.wait_text(fresh, shown)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.paste.text", "field:tree.session.surfaces")
def test_a_text_paste_reaches_the_split_and_the_scratch_by_pane_id(ctl, fresh):
    assert_ok(ctl.request("session.split", fresh, mode="on"))
    ctl.wait_mounted(fresh, "right")
    assert_ok(ctl.request("session.scratch", fresh, mode="on"))
    ctl.wait_mounted(fresh, "scratch")
    for kind, fallback in (("right", None), ("scratch", "left")):
        marker = f"pasted-into-{kind}"
        args = {"paneID": _pane_id(ctl, fresh, kind)} | ({"pane": fallback} if fallback else {})
        assert assert_ok(ctl.request("session.paste.text", fresh, text=marker, **args)) == {"id": fresh}
        ctl.wait_text(fresh, marker, pane=kind)
    assert_error(ctl.request("session.paste.text", fresh, text="x", paneID="nope"), "unknown pane id: nope")
    marker = "pasted-by-fallback"
    assert_ok(ctl.request("session.paste.text", fresh, text=marker, paneID="nope", pane="right"))
    ctl.wait_text(fresh, marker, pane="right")


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.paste.text")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        ({"text": "a\x00b"}, "text must not contain a NUL byte"),
        ({"text": "a", "pane": "middle"}, "--pane must be left, right, or scratch"),
        ({"text": "a", "pane": "right"}, "session has no split pane"),
        ({"text": "a", "pane": "scratch"}, "session has no scratch terminal"),
    ],
    ids=["nul", "bad-pane", "no-split", "no-scratch"],
)
def test_a_text_paste_refuses_a_pane_it_cannot_reach(ctl, fresh, args, error):
    assert_error(ctl.request("session.paste.text", fresh, **args), error)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.paste.text")
def test_a_text_paste_refuses_an_unknown_session(ctl):
    assert_error(ctl.request("session.paste.text", "zzz", text="a"), "no such session: zzz")


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.paste.text", "session.companion.page")
def test_a_text_paste_refuses_a_page_session(ctl, fresh, opened):
    path = ctl.instance.root / "paste-text-page.html"
    path.write_text("<!doctype html><title>Paste text page</title><body><p>page</p></body>")
    page = assert_ok(ctl.request("session.companion.page", fresh, html=str(path)))["id"]
    opened.insert(0, page)
    assert_error(
        ctl.request("session.paste.text", page, text="x"), "session.paste.text: not available on a page session"
    )


@pytest.mark.since("0.45.0")
@pytest.mark.parametrize("remote_origin", [HEADLESS], indirect=True)
@pytest.mark.covers("session.paste.text", "live.attach")
def test_a_headless_origin_refuses_a_text_paste_that_its_viewer_takes(remote_origin, remote_viewer):
    """ngterm-headless has no terminal to paste into; the desktop that shows its session pastes through its own."""
    origin = Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    local = None
    try:
        origin.wait_mounted(sid, "left")
        assert_error(
            origin.request("session.paste.text", sid, text="x"), "session.paste.text is not available on ngterm-headless"
        )
        origin.wait_response(
            origin.vocabulary.command("live.tree"), None,
            lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
        )
        local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
        remote_viewer.wait_mounted(local, "left", timeout=OVER_SSH)
        remote_viewer.wait_tree(
            lambda tree: (find_session(tree, local).get("presentation") or {}).get("state") == "connected",
            timeout=OVER_SSH,
        )
        marker = "pasted-through-the-viewer"
        assert assert_ok(remote_viewer.request("session.paste.text", local, text=marker)) == {"id": local}
        origin.wait_text(sid, marker, timeout=OVER_SSH)
    finally:
        if local is not None:
            remote_viewer.request("session.close", local)
        origin.request("session.close", sid)


# -- ported ahead of the level: `session.paste.text` below 0.45.0 (ported_ahead)

test_a_text_paste_is_framed_only_when_the_program_asked_and_cannot_close_the_frame_below_the_level = ported_ahead(
    test_a_text_paste_is_framed_only_when_the_program_asked_and_cannot_close_the_frame
)
test_a_text_paste_reaches_the_split_and_the_scratch_by_pane_id_below_the_level = ported_ahead(
    test_a_text_paste_reaches_the_split_and_the_scratch_by_pane_id
)
test_a_text_paste_refuses_a_pane_it_cannot_reach_below_the_level = ported_ahead(
    test_a_text_paste_refuses_a_pane_it_cannot_reach
)
test_a_text_paste_refuses_an_unknown_session_below_the_level = ported_ahead(
    test_a_text_paste_refuses_an_unknown_session
)
test_a_text_paste_refuses_a_page_session_below_the_level = ported_ahead(test_a_text_paste_refuses_a_page_session)
test_a_headless_origin_refuses_a_text_paste_that_its_viewer_takes_below_the_level = ported_ahead(
    test_a_headless_origin_refuses_a_text_paste_that_its_viewer_takes
)
