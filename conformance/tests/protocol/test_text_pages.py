"""Text pages (`session.overlay.open` with `textFile`) and what control does to them: a log page follows its file or
pauses (`session.overlay.follow`), a text page searches (`session.overlay.search`), a diff page steps between its
changes (`session.overlay.changes`) and jumps between its files (`session.overlay.files`), any of them wraps its
long lines (`session.overlay.wrap`), and a JSON Lines page lays its records out (`session.overlay.expand`). Each reads
back under the page's `htmlOverlays[].text` node."""

import time

import pytest
from agterm_conformance.match import assert_absent, assert_error, assert_ok, find_session
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import DEFAULT_TIMEOUT, WaitTimeout

UNKNOWN = "missing"
NOT_LOADED = "page not loaded"


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _file(ctl, name, text):
    path = ctl.instance.root / name
    path.write_text(text, encoding="utf-8")
    return path


def _text(ctl, sid, check=lambda text: True, timeout=DEFAULT_TIMEOUT):
    """The session-wide page's `text` node once the page has loaded and `check` holds for it within `timeout`."""

    def ready(tree):
        pages = find_session(tree, sid).get("htmlOverlays", [])
        assert len(pages) == 1 and pages[0]["state"] == "loaded", pages
        text = pages[0].get("text")
        assert text is not None and check(text), text
        return text

    return ready(ctl.wait_tree(ready, timeout))


def _once_loaded(ctl, cmd, sid, **args):
    """A step goes to the page's renderer, which answers `page not loaded` (changing nothing) until it is up."""
    return ctl.wait_response(cmd, sid, lambda response: response.ok or response.error != NOT_LOADED, **args)


def _open_text(ctl, sid, path, **args):
    assert_ok(ctl.request("session.overlay.open", sid, textFile=str(path), **args))


# -- log pages: session.overlay.open with tail or followFile

TAIL_WITHOUT_TEXT = "session.overlay.open: --tail and --follow-file require --text"
TAIL_WITH_LINE = "session.overlay.open: --tail and --follow-file cannot be combined with --line"
TAIL_RANGE = "session.overlay.open: --tail must be 1...100000"
LOG_FIELDS = ("tail", "following", "lines", "clipped", "waiting", "unreadable")


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.open")
def test_log_open_refusals(ctl):
    root = ctl.instance.root
    log = str(root / "app.log")
    # a log option with no text file is refused ahead of any source's own checks, after a stray line
    for args in [{}, {"command": "cat"}, {"image": "relative", "wait": True}, {"markdownFile": str(root / "x.md")},
                 {"html": str(root / "x.html")}]:
        for option in ({"tail": 10}, {"followFile": True}):
            assert_error(ctl.request("session.overlay.open", UNKNOWN, **args, **option), TAIL_WITHOUT_TEXT)
    assert_error(ctl.request("session.overlay.open", UNKNOWN, line=3, tail=10),
                 "session.overlay.open: --line requires --text")
    # beside a line, then out of range, after the text page's own options and line checks
    for option in ({"tail": 10}, {"followFile": True}):
        assert_error(ctl.request("session.overlay.open", UNKNOWN, textFile=log, line=3, **option), TAIL_WITH_LINE)
    for tail in (0, -1, 100001):
        assert_error(ctl.request("session.overlay.open", UNKNOWN, textFile=log, tail=tail), TAIL_RANGE)
    assert_error(ctl.request("session.overlay.open", UNKNOWN, textFile=log, line=0, tail=10),
                 "session.overlay.open: --line must be 1 or more")
    assert_error(ctl.request("session.overlay.open", UNKNOWN, textFile=str(root / "x.md"), tail=10),
                 "session.overlay.open: --text must be a source, config, text or log file")

    # the app reads the log's last lines before it opens anything: a missing log or a binary end opens no page
    sid = _new(ctl)
    try:
        missing = root / "missing.log"
        assert_error(ctl.request("session.overlay.open", sid, textFile=str(missing), followFile=True),
                     f"session.overlay.open: unreadable text file: {missing}")
        binary = root / "binary.log"
        binary.write_bytes(b"first line\n\xff\xfe\x00\n")
        assert_error(ctl.request("session.overlay.open", sid, textFile=str(binary), tail=5),
                     f"session.overlay.open: not a UTF-8 text file: {binary}")
        assert_absent(find_session(ctl.tree(), sid), "htmlOverlays")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_log_page_reads_back_its_tail_and_follow_state(ctl):
    path = _file(ctl, "follow.log", "first log line\nsecond log line\n")
    sid = _new(ctl)
    try:
        # a tail alone shows the log once, paused
        _open_text(ctl, sid, path, tail=20)
        text = _text(ctl, sid)
        assert (text["file"], text["tail"], text["following"]) == (str(path), 20, False), text
        for field in LOG_FIELDS:
            assert field in text, (field, text)
        assert_absent(text, "line", "language")
        assert_ok(ctl.request("session.overlay.close", sid))
        # follow-file follows, with the default tail
        _open_text(ctl, sid, path, followFile=True)
        text = _text(ctl, sid)
        assert (text["tail"], text["following"]) == (5000, True), text
        assert_ok(ctl.request("session.overlay.close", sid))
        # a plain text page has none of the log fields
        _open_text(ctl, sid, path)
        text = _text(ctl, sid)
        assert_absent(text, *LOG_FIELDS)
    finally:
        ctl.request("session.close", sid)


def _lines(ctl, sid, lines, **expected):
    """The log page's node once it shows `lines` lines and holds `expected`'s fields."""
    return _text(ctl, sid, lambda text: text["lines"] == lines and all(text[k] == v for k, v in expected.items()))


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_log_page_follows_appends_rotation_and_truncation(ctl):
    path = _file(ctl, "follow.log", "first log line\nsecond log line\n")
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, tail=50, followFile=True)
        _lines(ctl, sid, 2, following=True, waiting=False)
        # an append is read at the next check
        with path.open("a", encoding="utf-8") as log:
            log.write("third log line\n")
        _lines(ctl, sid, 3)
        # a rotation: the path names a new file, which the page follows from its start
        path.rename(path.with_name("follow.log.1"))
        _lines(ctl, sid, 3, waiting=True)
        path.write_text("fresh\n", encoding="utf-8")
        _lines(ctl, sid, 1, waiting=False)
        # copytruncate: the file shrinks in place and the page shows what follows the truncation
        with path.open("a", encoding="utf-8") as log:
            log.write("a\nb\nc\n")
        _lines(ctl, sid, 4)
        with path.open("r+", encoding="utf-8") as log:
            log.truncate(0)
            log.write("after truncation\n")
        _lines(ctl, sid, 1, clipped=False, unreadable=False)
        # an end that turns binary keeps the text shown and marks it unreadable
        with path.open("ab") as log:
            log.write(b"\x00\xff\n")
        _lines(ctl, sid, 1, unreadable=True)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.reload", "field:tree.session.htmlOverlays")
def test_a_log_page_reloaded_fast_ends_loaded_and_keeps_following(ctl):
    path = _file(ctl, "follow.log", "first log line\nsecond log line\n")
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, tail=50, followFile=True)
        _lines(ctl, sid, 2, following=True)
        for args in ({}, {"current": True}) * 5:
            assert_ok(ctl.request("session.overlay.reload", sid, **args))
        _lines(ctl, sid, 2, following=True)
        # no late load start from the burst leaves the page loading
        time.sleep(1)
        _lines(ctl, sid, 2, following=True)
        with path.open("a", encoding="utf-8") as log:
            log.write("third log line\n")
        _lines(ctl, sid, 3, following=True)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.follow", "field:tree.session.htmlOverlays")
def test_a_paused_log_page_reads_nothing_until_resumed(ctl):
    path = _file(ctl, "follow.log", "first log line\nsecond log line\n")
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, tail=50, followFile=True)
        _lines(ctl, sid, 2, following=True)
        assert assert_ok(ctl.request("session.overlay.follow", sid, mode="off")) == {"id": sid, "text": "paused"}
        _lines(ctl, sid, 2, following=False)
        with path.open("a", encoding="utf-8") as log:
            log.write("third log line\n")
        # a paused page checks nothing: well past two checks, it still shows what it had
        time.sleep(2.5)
        assert _text(ctl, sid)["lines"] == 2
        # a resume reads at once
        assert assert_ok(ctl.request("session.overlay.follow", sid, mode="on")) == {"id": sid, "text": "following"}
        _lines(ctl, sid, 3, following=True)
        # a page opened paused (a tail alone) shows the log once and reads it again only when followed
        assert_ok(ctl.request("session.overlay.close", sid))
        _open_text(ctl, sid, path, tail=50)
        _lines(ctl, sid, 3, following=False)
        with path.open("a", encoding="utf-8") as log:
            log.write("fourth log line\n")
        time.sleep(2.5)
        assert _text(ctl, sid)["lines"] == 3
        assert_ok(ctl.request("session.overlay.follow", sid))
        _lines(ctl, sid, 4, following=True)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.open", "field:tree.session.htmlOverlays")
def test_a_log_reads_only_its_tail(ctl):
    # over the whole-file cap a text page is refused, while a log page reads only its last lines
    path = ctl.instance.root / "big.log"
    line = "x" * 1023 + "\n"
    path.write_text(line * (5 << 10), encoding="utf-8")
    sid = _new(ctl)
    try:
        assert_error(ctl.request("session.overlay.open", sid, textFile=str(path)),
                     f"session.overlay.open: text file too large (over 4 MB): {path}")
        _open_text(ctl, sid, path, tail=10)
        _lines(ctl, sid, 10, tail=10, clipped=False)
        assert_ok(ctl.request("session.overlay.close", sid))
        # one line longer than the read window shows clipped, from its first whole character
        long_line = ctl.instance.root / "long.log"
        long_line.write_text("y" * (3 << 20) + "\n", encoding="utf-8")
        _open_text(ctl, sid, long_line, tail=5)
        _lines(ctl, sid, 1, clipped=True)
    finally:
        ctl.request("session.close", sid)


# -- session.overlay.follow


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.follow", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_follow_answers_the_state_it_left(ctl):
    path = _file(ctl, "follow.log", "first log line\nsecond log line\n")
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, tail=50, followFile=True)
        text = _text(ctl, sid)
        assert (text["file"], text["tail"], text["following"]) == (str(path), 50, True)
        # an absent mode toggles; on and off are idempotent
        for mode, state in [("off", "paused"), ("off", "paused"), ("toggle", "following"), ("on", "following"),
                            (None, "paused"), ("on", "following")]:
            response = ctl.request("session.overlay.follow", sid, **({} if mode is None else {"mode": mode}))
            assert assert_ok(response) == {"id": sid, "text": state}, mode
            assert _text(ctl, sid)["following"] is (state == "following"), mode
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.follow")
def test_follow_refusals(ctl):
    # the mode is checked before anything is looked up
    assert_error(ctl.request("session.overlay.follow", UNKNOWN, mode="maybe"), "invalid overlay follow mode: maybe")
    sid = _new(ctl)
    try:
        assert_error(ctl.request("session.overlay.follow", sid, mode="on"), "no overlay")
        # a text page opened without --tail or --follow-file is no log page
        _open_text(ctl, sid, _file(ctl, "notes.txt", "plain text\n"))
        _text(ctl, sid)
        assert_error(ctl.request("session.overlay.follow", sid, mode="on"), "no log page")
    finally:
        ctl.request("session.close", sid)


# -- session.overlay.search

SEARCHED = "alpha one\nbeta\nalpha two\ngamma\nalpha three\n"


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.search", "field:tree.session.htmlOverlays")
def test_text_page_search_sets_steps_and_closes(ctl):
    path = _file(ctl, "searched.txt", SEARCHED)
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        assert_absent(_text(ctl, sid), "search")
        assert assert_ok(ctl.request("session.overlay.search", sid, text="alpha")) == {"id": sid}
        # the page counts the matches and picks the current one; a step moves on from it and wraps
        search = _text(ctl, sid, lambda text: text.get("search", {}).get("matches") == 3)["search"]
        assert search["query"] == "alpha" and 1 <= search["current"] <= 3, search
        start = search["current"]
        forward = assert_ok(_once_loaded(ctl, "session.overlay.search", sid, to="next"))
        assert forward == {"id": sid, "text": f"{start % 3 + 1} of 3"}
        back = assert_ok(ctl.request("session.overlay.search", sid, to="prev"))
        assert back == {"id": sid, "text": f"{start} of 3"}
        _text(ctl, sid, lambda text: text["search"] == {"query": "alpha", "matches": 3, "current": start})
        assert assert_ok(ctl.request("session.overlay.search", sid, to="close")) == {"id": sid}
        assert_absent(_text(ctl, sid), "search")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.search")
def test_overlay_search_refusals(ctl):
    # one of a query and a step, checked before anything is looked up
    for args, error in [
        ({}, "session.overlay.search needs text, --next, --prev or --close"),
        ({"text": "a", "to": "next"}, "session.overlay.search: text cannot be combined with --next, --prev or --close"),
        ({"text": ""}, "session.overlay.search: text must not be empty"),
        ({"to": "sideways"}, "invalid overlay search direction: sideways"),
    ]:
        assert_error(ctl.request("session.overlay.search", UNKNOWN, **args), error)
    sid = _new(ctl)
    try:
        assert_error(ctl.request("session.overlay.search", sid, text="a"), "no overlay")
        markdown = _file(ctl, "searched.md", "# Heading\n")
        assert_ok(ctl.request("session.overlay.open", sid, markdownFile=str(markdown)))
        assert_error(ctl.request("session.overlay.search", sid, text="a"), "no text page")
        assert_ok(ctl.request("session.overlay.close", sid))
        _open_text(ctl, sid, _file(ctl, "unsearched.txt", SEARCHED))
        _text(ctl, sid)
        assert_error(ctl.request("session.overlay.search", sid, to="next"), "no search query: set one first")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.search", "session.overlay.follow", "field:tree.session.htmlOverlays")
def test_a_search_step_pauses_a_following_log_page(ctl):
    path = _file(ctl, "searched.log", SEARCHED)
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, tail=50, followFile=True)
        _lines(ctl, sid, 5, following=True)
        assert_ok(ctl.request("session.overlay.search", sid, text="alpha"))
        # a following page starts its search at the last match
        _text(ctl, sid, lambda text: text.get("search") == {"query": "alpha", "matches": 3, "current": 3})
        # a step moves off the end the page follows, so it pauses first
        assert assert_ok(_once_loaded(ctl, "session.overlay.search", sid, to="next")) == {"id": sid, "text": "1 of 3"}
        _text(ctl, sid, lambda text: text["following"] is False and text["search"]["current"] == 1)
        assert assert_ok(ctl.request("session.overlay.follow", sid)) == {"id": sid, "text": "following"}
    finally:
        ctl.request("session.close", sid)


# How many appends the followed log with a search gets, and how long the page has to show each one.
APPENDS = 10
APPEND_SHOWN_WITHIN = 5.0


@pytest.mark.since("0.45.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.search", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("lines", [2, 3000], ids=["short", "long"])
def test_a_followed_highlighted_log_keeps_its_search_through_appends(ctl, lines):
    # upstream's testAHighlightedCRLFLogKeepsSearchingAndFollowingThroughAnAppend (#1075): the search marks its
    # matches as static ranges, so each append is shown at once with its match counted and the page still follows
    path = ctl.instance.root / f"events-{lines}.json"
    path.write_bytes(b"".join(b'{"a": %d}\r\n' % n for n in range(1, lines + 1)))
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, tail=100000, followFile=True)
        _lines(ctl, sid, lines, following=True)
        assert assert_ok(ctl.request("session.overlay.search", sid, text="a")) == {"id": sid}
        _text(ctl, sid, lambda text: text.get("search") == {"query": "a", "matches": lines, "current": lines})
        for shown in range(lines + 1, lines + 1 + APPENDS):
            with path.open("ab") as log:
                log.write(b'{"a": %d}\r\n' % shown)
            expected = {"query": "a", "matches": shown, "current": lines}

            def appended(text, shown=shown, expected=expected):
                return text["lines"] == shown and text["following"] is True and text.get("search") == expected

            _text(ctl, sid, appended, timeout=APPEND_SHOWN_WITHIN)
    finally:
        ctl.request("session.close", sid)


test_a_followed_highlighted_log_keeps_its_search_through_appends_below_the_level = ported_ahead(
    test_a_followed_highlighted_log_keeps_its_search_through_appends
)


MANY_MATCHES = 3000
MANY_MATCHES_SHOWN_WITHIN = 6.0


@pytest.mark.since("0.41.0")
@pytest.mark.covers("session.overlay.search", "session.overlay.open", "field:tree.session.htmlOverlays")
@pytest.mark.upstream_bug(
    "text-search-many-matches-stalls",
    reason="upstream's Resources/markdown/text.js sets a plain page as one text node (code.textContent) and each ANSI "
    "run as one span's text, then paints every match through CSS.highlights; WebCore's "
    "MarkedText::collectForHighlights checks every highlight range on each line box of that node. Known from the "
    "code, not yet seen in a reference-macos run; the stall was measured only on ngterm's WPE build before its "
    "text-split fix",
)
@pytest.mark.parametrize("color", ["", "\x1b[32m"], ids=["plain", "one-color"])
def test_a_followed_log_counts_each_append_soon_with_thousands_of_matches(ctl, color):
    # a search that marks thousands of matches on a plain or one-color log must leave the page free to take the
    # next append: the count shows each one within a few seconds, as the log grows
    lines = "".join(f'{{"a": {n}}}\n' for n in range(MANY_MATCHES))
    path = _file(ctl, "matches.log", color + lines)
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, tail=5000, followFile=True)
        _lines(ctl, sid, MANY_MATCHES, following=True)
        assert_ok(ctl.request("session.overlay.search", sid, text="a"))
        _text(ctl, sid, lambda text: text.get("search", {}).get("matches") == MANY_MATCHES)
        for appended in range(1, 4):
            count = MANY_MATCHES + appended
            with path.open("a", encoding="utf-8") as log:
                log.write(f'{{"a": {count}}}\n')
            _text(
                ctl,
                sid,
                lambda text, count=count: text["lines"] == count and text.get("search", {}).get("matches") == count,
                timeout=MANY_MATCHES_SHOWN_WITHIN,
            )
    finally:
        ctl.request("session.close", sid)


# SGR colors, another CSI, a charset switch, an APC, tmux passthrough (with a color and a hyperlink inside) and a DCS
# cut off at the end, as upstream's testColorEscapesBecomeStyledTextAndSearchReadsTheShownText writes them; the page
# shows "bugs+impl started\nfail red plain\ngreen\nok still xy\nend"
COLORED = (
    "\x1b[36mbugs+impl\x1b[39m started\n\x1b[1;38;5;196mfail\x1b[22m red\x1b[0m \x1b(B\x1b[2Kplain\n"
    "\x1b[1;38:2::0:128:0mgreen\x1b[0m\n"
    "\x1b[32mok\x1b[>4;1m still\x1b[0m \x1b_Gf=1;AA\x1b\\x\x1bPtmux;\x1b\x1b[31mhidden\x1b\\y"
    "\x1bPtmux;\x1b\x1b]8;;http://x\x1b\x1b\\label\x1b\x1b]8;;\x1b\x1b\\\x1b\\\nend\x1bP1+r6b"
)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.search", "session.overlay.open", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("log", [False, True], ids=["text", "log"])
def test_a_colored_page_searches_only_the_text_it_shows(ctl, log):
    # a text or log page shows what its escape sequences draw and drops the sequences themselves, so search finds
    # the shown text, also across a dropped sequence, and nothing inside one
    path = _file(ctl, "agents.log", COLORED)
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, **({"tail": 50} if log else {}))
        _text(ctl, sid)
        for query, matches in [("impl started", 1), ("red plain", 1), ("ok still xy", 1), ("[36m", 0), ("38;5", 0),
                               ("hidden", 0), ("label", 0), ("tmux", 0), ("Gf=1", 0), ("r6b", 0), ("\x1b", 0)]:
            assert assert_ok(ctl.request("session.overlay.search", sid, text=query)) == {"id": sid}
            # a step carries its query, so its answer counts that query on the page
            step = _once_loaded(ctl, "session.overlay.search", sid, to="next")
            assert assert_ok(step) == {"id": sid, "text": f"{matches} of {matches}"}, query
            _text(ctl, sid, lambda text, query=query, matches=matches: text.get("search") == {
                "query": query, "matches": matches, "current": matches})
    finally:
        ctl.request("session.close", sid)


# -- session.overlay.changes

# two changes, one per hunk, short enough to fit on screen
DIFF = """\
--- a/notes.txt
+++ b/notes.txt
@@ -1,3 +1,3 @@
 one
-two
+TWO
 three
@@ -10,3 +10,3 @@
 ten
-eleven
+ELEVEN
 twelve
"""


@pytest.mark.since("0.41.1")
@pytest.mark.covers("session.overlay.changes", "field:tree.session.htmlOverlays")
def test_diff_page_steps_between_changes(ctl):
    path = _file(ctl, "change.diff", DIFF)
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        # the page reports its count before any step
        assert _text(ctl, sid, lambda text: "changes" in text)["changes"] == {"count": 2, "current": 0}
        first = assert_ok(_once_loaded(ctl, "session.overlay.changes", sid, to="next"))
        assert first == {"id": sid, "text": "1 of 2"}
        for to, reached in [("next", 2), ("next", 1), ("prev", 2)]:
            response = ctl.request("session.overlay.changes", sid, to=to)
            assert assert_ok(response) == {"id": sid, "text": f"{reached} of 2"}, to
        _text(ctl, sid, lambda text: text["changes"] == {"count": 2, "current": 2})
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.41.1")
@pytest.mark.covers("session.overlay.changes")
def test_overlay_changes_refusals(ctl):
    # the step is checked before anything is looked up
    assert_error(ctl.request("session.overlay.changes", UNKNOWN), "session.overlay.changes requires to next or prev")
    assert_error(ctl.request("session.overlay.changes", UNKNOWN, to="sideways"),
                 "invalid overlay changes direction: sideways")
    sid = _new(ctl)
    try:
        assert_error(ctl.request("session.overlay.changes", sid, to="next"), "no overlay")
        _open_text(ctl, sid, _file(ctl, "plain.txt", DIFF))
        _text(ctl, sid)
        assert_error(ctl.request("session.overlay.changes", sid, to="next"), "no diff page")
        assert_ok(ctl.request("session.overlay.close", sid))
        # a patch with no hunk has nothing to step to
        _open_text(ctl, sid, _file(ctl, "empty.diff", "nothing changed here\n"))
        _text(ctl, sid)
        assert_error(_once_loaded(ctl, "session.overlay.changes", sid, to="next"), "no changes")
    finally:
        ctl.request("session.close", sid)


# -- session.overlay.files


def _section(name, lines, changes):
    """One file of a git patch with `lines` lines, `changes` naming the lines changed."""
    rows = [f"diff --git a/{name} b/{name}", f"--- a/{name}", f"+++ b/{name}", f"@@ -1,{lines} +1,{lines} @@"]
    for i in range(lines):
        rows += [f"-old {i}", f"+new {i}"] if i in changes else [f" line {i}"]
    return rows


# three files, long enough that each header needs a scroll, holding four changes: one in a.go, two in b.go, one in c.go
FILES_DIFF = "\n".join(_section("a.go", 60, [2]) + _section("b.go", 60, [20, 40]) + _section("c.go", 60, [3])) + "\n"


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.files", "session.overlay.changes", "field:tree.session.htmlOverlays")
def test_a_diff_page_jumps_between_its_files(ctl):
    path = _file(ctl, "files.diff", FILES_DIFF)
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        # the page reports the file in view before any jump
        assert _text(ctl, sid, lambda text: "files" in text)["files"] == {"count": 3, "current": 1, "path": "a.go"}
        jump = assert_ok(_once_loaded(ctl, "session.overlay.files", sid, to="3"))
        assert jump == {"id": sid, "text": "3 of 3: c.go"}
        # the model takes the file before the answer
        [page] = find_session(ctl.tree(), sid)["htmlOverlays"]
        assert page["text"]["files"] == {"count": 3, "current": 3, "path": "c.go"}
        # by its path; the jump makes the file's first change current, so a step goes on from there
        jump = assert_ok(ctl.request("session.overlay.files", sid, to="b.go"))
        assert jump == {"id": sid, "text": "2 of 3: b.go"}
        _text(ctl, sid, lambda text: text.get("changes") == {"count": 4, "current": 2})
        assert assert_ok(ctl.request("session.overlay.changes", sid, to="next")) == {"id": sid, "text": "3 of 4"}
        assert assert_ok(ctl.request("session.overlay.changes", sid, to="next")) == {"id": sid, "text": "4 of 4"}
        # a step shows the file holding the change it reached
        _text(ctl, sid, lambda text: text["files"] == {"count": 3, "current": 3, "path": "c.go"})
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.files")
def test_overlay_files_refusals(ctl):
    # the file is checked before anything is looked up
    for args in ({}, {"to": ""}):
        assert_error(ctl.request("session.overlay.files", UNKNOWN, **args),
                     "session.overlay.files requires to, a file number or path")
    assert_error(ctl.request("session.overlay.files", UNKNOWN, to="1", pane="middle"),
                 "session.overlay: --pane must be left or right")
    sid = _new(ctl)
    try:
        assert_error(ctl.request("session.overlay.files", sid, to="1"), "no overlay")
        _open_text(ctl, sid, _file(ctl, "plain.txt", FILES_DIFF))
        _text(ctl, sid)
        assert_error(ctl.request("session.overlay.files", sid, to="1"), "no diff page")
        assert_ok(ctl.request("session.overlay.close", sid))
        _open_text(ctl, sid, _file(ctl, "files.patch", FILES_DIFF))
        _text(ctl, sid, lambda text: "files" in text)
        for missing in ("4", "0", "x.go", "b/b.go"):
            assert_error(_once_loaded(ctl, "session.overlay.files", sid, to=missing), f"no file {missing}")
        assert_ok(ctl.request("session.overlay.close", sid))
        # hunks with no file header name no file
        _open_text(ctl, sid, _file(ctl, "bare.diff", DIFF.split("\n", 2)[2]))
        assert_absent(_text(ctl, sid, lambda text: "changes" in text), "files")
        assert_error(_once_loaded(ctl, "session.overlay.files", sid, to="1"), "no file 1")
    finally:
        ctl.request("session.close", sid)




def _rebuilding(ctl, sid):
    """Waits briefly for a theme change to start rebuilding the page; a rebuild done between two reads goes unseen."""
    try:
        ctl.wait_tree(lambda tree: find_session(tree, sid)["htmlOverlays"][0]["state"] != "loaded", 5)
    except WaitTimeout:
        pass


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.files", "session.overlay.changes", "session.overlay.reload", "theme.set",
                    "field:tree.session.htmlOverlays")
def test_a_theme_change_and_a_reload_keep_the_file_in_view(ctl):
    # a theme change rebuilds the page from the text it shows and keeps the jump's file and its change; a reload reads
    # the file again and keeps where the page was scrolled, so the same file stays in view (#997)
    path = _file(ctl, "kept.diff", FILES_DIFF)
    found = assert_ok(ctl.request("theme.list"))
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        _text(ctl, sid, lambda text: "files" in text)
        jump = assert_ok(_once_loaded(ctl, "session.overlay.files", sid, to="b.go"))
        assert jump == {"id": sid, "text": "2 of 3: b.go"}
        other = next(name for name in found["themes"] if name != found.get("theme"))
        assert_ok(ctl.request("theme.set", name=other, dark="none"))
        _rebuilding(ctl, sid)
        # the rebuilt page goes on from the jump's change, not from the top
        reply = assert_ok(_once_loaded(ctl, "session.overlay.changes", sid, to="next"))
        assert reply == {"id": sid, "text": "3 of 4"}
        assert _text(ctl, sid)["files"] == {"count": 3, "current": 2, "path": "b.go"}
        assert_ok(ctl.request("session.overlay.reload", sid))
        # the fresh read starts the steps over and keeps where the page was scrolled
        text = _text(ctl, sid, lambda text: "files" in text and text.get("changes", {}).get("current") == 0)
        assert text["files"] == {"count": 3, "current": 2, "path": "b.go"}, text
    finally:
        ctl.request("session.close", sid)
        if found.get("sync"):
            ctl.request("theme.set", light=found["light"], dark=found["dark"])
        elif found.get("theme"):
            ctl.request("theme.set", name=found["theme"], dark="none")
        else:
            ctl.request("theme.set")

def _git_colored(patch):
    """`patch` as `git diff --color=always` writes it: headers bold, hunk headers cyan, removed rows red, added rows
    green with their sign colored apart, and a reset after every row."""
    rows = []
    for row in patch.splitlines():
        if row.startswith(("--- ", "+++ ")):
            rows.append(f"\x1b[1m{row}\x1b[m")
        elif row.startswith("@@"):
            rows.append(f"\x1b[36m{row}\x1b[m")
        elif row.startswith("-"):
            rows.append(f"\x1b[31m{row}\x1b[m")
        elif row.startswith("+"):
            rows.append(f"\x1b[32m+\x1b[m\x1b[32m{row[1:]}\x1b[m")
        else:
            rows.append(f"{row}\x1b[m")
    return "\n".join(rows) + "\n"


def _found(ctl, sid, query, matches):
    """The page counts `matches` of `query`; a step carries its query, so its answer counts that query."""
    assert assert_ok(ctl.request("session.overlay.search", sid, text=query)) == {"id": sid}
    step = _once_loaded(ctl, "session.overlay.search", sid, to="next")
    assert assert_ok(step) == {"id": sid, "text": f"{matches} of {matches}"}, query


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.changes", "session.overlay.search", "field:tree.session.htmlOverlays")
def test_a_colored_diff_page_steps_between_its_changes_and_shows_no_escape(ctl):
    # a `git diff --color=always` saved as .diff is still a patch: its colors drop out and it has the changes of
    # the plain patch
    path = _file(ctl, "colored.diff", _git_colored(DIFF))
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        assert _text(ctl, sid, lambda text: "changes" in text)["changes"] == {"count": 2, "current": 0}
        first = assert_ok(_once_loaded(ctl, "session.overlay.changes", sid, to="next"))
        assert first == {"id": sid, "text": "1 of 2"}
        assert assert_ok(ctl.request("session.overlay.changes", sid, to="next")) == {"id": sid, "text": "2 of 2"}
        for query, matches in [("twelve", 1), ("+++ b/notes.txt", 1), ("[1m", 0), ("[32m", 0), ("\x1b", 0)]:
            _found(ctl, sid, query, matches)
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.open", "session.overlay.search", "session.overlay.follow",
                    "field:tree.session.htmlOverlays")
def test_a_followed_log_shows_no_fragment_of_an_escape_until_a_write_completes_it(ctl):
    path = _file(ctl, "partial.log", "first line\n")
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, tail=50, followFile=True)
        _lines(ctl, sid, 1, following=True)
        # a write that stops inside a color sequence shows its text and nothing of the sequence
        with path.open("a", encoding="utf-8") as log:
            log.write("partial \x1b[3")
        _lines(ctl, sid, 2, following=True)
        for query, matches in [("partial", 1), ("[3", 0), ("\x1b", 0)]:
            _found(ctl, sid, query, matches)
        # the steps paused the page; the write that completes the sequence paints its color and leaves no fragment
        assert assert_ok(ctl.request("session.overlay.follow", sid, mode="on")) == {"id": sid, "text": "following"}
        with path.open("a", encoding="utf-8") as log:
            log.write("1mred\x1b[0m done\nnext line\n")
        _lines(ctl, sid, 3, following=True)
        for query, matches in [("partial red done", 1), ("1mred", 0), ("[3", 0), ("[0m", 0)]:
            _found(ctl, sid, query, matches)
    finally:
        ctl.request("session.close", sid)


# -- session.overlay.wrap


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.wrap", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_wrap_answers_the_state_it_left(ctl):
    path = _file(ctl, "wrap.txt", "short\n" + "long " * 400 + "\n")
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        # a page opens unwrapped, which reads back as no `wrap` at all
        assert_absent(_text(ctl, sid), "wrap")
        # an absent mode toggles; on and off are idempotent
        for mode, state in [("on", "wrapped"), ("on", "wrapped"), ("toggle", "unwrapped"), (None, "wrapped"),
                            ("off", "unwrapped"), ("off", "unwrapped")]:
            response = ctl.request("session.overlay.wrap", sid, **({} if mode is None else {"mode": mode}))
            assert assert_ok(response) == {"id": sid, "text": state}, mode
            assert _text(ctl, sid).get("wrap") is (True if state == "wrapped" else None), mode
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.wrap")
def test_wrap_refuses_a_bad_mode_and_a_session_without_a_page(ctl):
    # the mode is checked before anything is looked up
    assert_error(ctl.request("session.overlay.wrap", UNKNOWN, mode="sideways"), "invalid overlay wrap mode: sideways")
    sid = _new(ctl)
    try:
        assert_error(ctl.request("session.overlay.wrap", sid, mode="on"), "no overlay")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.wrap", "session.overlay.reload")
def test_wrap_lives_on_its_page_and_starts_off(ctl):
    path = _file(ctl, "wrap.txt", "long " * 400 + "\n")
    markdown = _file(ctl, "wrap.md", "# notes\n")
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        _text(ctl, sid)
        assert_ok(ctl.request("session.overlay.wrap", sid, mode="on"))
        # a reload keeps the page's wrap
        assert_ok(ctl.request("session.overlay.reload", sid))
        _text(ctl, sid, lambda text: text.get("wrap") is True)
        assert_ok(ctl.request("session.overlay.close", sid))
        # the wrap is the page's: the file opened again starts unwrapped
        _open_text(ctl, sid, path)
        assert_absent(_text(ctl, sid), "wrap")
        assert_ok(ctl.request("session.overlay.close", sid))
        assert_ok(ctl.request("session.overlay.open", sid, markdownFile=str(markdown)))
        assert_error(ctl.request("session.overlay.wrap", sid, mode="on"), "no text page")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.wrap", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_wrap_reaches_a_pane_page_by_its_pane(ctl):
    path = _file(ctl, "wrap.txt", "long " * 400 + "\n")
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        _open_text(ctl, sid, path, pane="right")
        _text(ctl, sid)
        # the other pane and the session-wide slot hold no page
        for args in ({"pane": "left"}, {}):
            assert_error(ctl.request("session.overlay.wrap", sid, mode="on", **args), "no overlay")
        assert_absent(_text(ctl, sid), "wrap")
        for mode, state in [("on", "wrapped"), ("toggle", "unwrapped")]:
            response = ctl.request("session.overlay.wrap", sid, mode=mode, pane="right")
            assert assert_ok(response) == {"id": sid, "text": state}, mode
            assert _text(ctl, sid).get("wrap") is (True if state == "wrapped" else None), mode
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.wrap", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_a_wrapped_log_page_keeps_following_its_growing_file(ctl):
    path = _file(ctl, "wrap.log", "".join(f"line {n} " + "long " * 100 + "\n" for n in range(1, 21)))
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path, followFile=True)
        _text(ctl, sid, lambda text: text.get("following") is True and text.get("lines") == 20)
        assert assert_ok(ctl.request("session.overlay.wrap", sid, mode="on")) == {"id": sid, "text": "wrapped"}
        with path.open("a", encoding="utf-8") as log:
            log.write("".join(f"line {n} " + "grown " * 100 + "\n" for n in range(21, 31)))
        text = _text(ctl, sid, lambda text: text.get("lines") == 30)
        assert text.get("following") is True and text.get("wrap") is True, text
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.42.0")
@pytest.mark.covers("session.overlay.wrap", "theme.set", "field:tree.session.htmlOverlays")
def test_a_diff_page_wraps_and_a_theme_change_keeps_it(ctl):
    path = _file(ctl, "wrap.diff", DIFF.replace("+TWO\n", "+TWO " + "wide " * 200 + "\n", 1))
    found = assert_ok(ctl.request("theme.list"))
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        _text(ctl, sid, lambda text: "changes" in text)
        assert assert_ok(ctl.request("session.overlay.wrap", sid)) == {"id": sid, "text": "wrapped"}
        other = next(name for name in found["themes"] if name != found.get("theme"))
        assert_ok(ctl.request("theme.set", name=other, dark="none"))
        text = _text(ctl, sid)
        assert text.get("wrap") is True and "changes" in text, text
    finally:
        ctl.request("session.close", sid)
        if found.get("sync"):
            ctl.request("theme.set", light=found["light"], dark=found["dark"])
        elif found.get("theme"):
            ctl.request("theme.set", name=found["theme"], dark="none")
        else:
            ctl.request("theme.set")


# -- session.overlay.expand

RECORDS = '{"a":1,"b":[1,2]}\nnot json\n{"c":{}}\n'
NOT_RECORDS = "no JSON Lines page"


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.expand", "session.overlay.open", "field:tree.session.htmlOverlays")
@pytest.mark.parametrize("name", ["events.jsonl", "trace.NDJSON"])
def test_expand_answers_the_state_it_left(ctl, name):
    path = _file(ctl, name, RECORDS)
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        # a JSON Lines page names its own language and opens as written, which reads back as no `expand` at all
        text = _text(ctl, sid)
        assert text["language"] == "jsonl", text
        assert_absent(text, "expand")
        # an absent mode toggles; on and off are idempotent
        for mode, state in [("on", "expanded"), ("on", "expanded"), ("toggle", "collapsed"), (None, "expanded"),
                            ("off", "collapsed"), ("off", "collapsed")]:
            response = ctl.request("session.overlay.expand", sid, **({} if mode is None else {"mode": mode}))
            assert assert_ok(response) == {"id": sid, "text": state}, mode
            assert _text(ctl, sid).get("expand") is (True if state == "expanded" else None), mode
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.expand")
def test_expand_refusals(ctl):
    # the mode and the pane are checked before anything is looked up
    assert_error(ctl.request("session.overlay.expand", UNKNOWN, mode="sideways"),
                 "invalid overlay expand mode: sideways")
    assert_error(ctl.request("session.overlay.expand", UNKNOWN, mode="on", pane="middle"),
                 "session.overlay: --pane must be left or right")
    records = _file(ctl, "refused.jsonl", RECORDS)
    sid = _new(ctl)
    try:
        assert_error(ctl.request("session.overlay.expand", sid, mode="on"), "no overlay")
        # a JSON file, a plain text page and a Markdown page are no JSON Lines page
        for name, text in [("one.json", '{"a":1}\n'), ("notes.txt", RECORDS)]:
            _open_text(ctl, sid, _file(ctl, name, text))
            _text(ctl, sid)
            assert_error(ctl.request("session.overlay.expand", sid, mode="on"), NOT_RECORDS)
            assert_ok(ctl.request("session.overlay.close", sid))
        markdown = _file(ctl, "notes.md", "# notes\n")
        assert_ok(ctl.request("session.overlay.open", sid, markdownFile=str(markdown)))
        assert_error(ctl.request("session.overlay.expand", sid, mode="on"), NOT_RECORDS)
        assert_ok(ctl.request("session.overlay.close", sid))
        # a log page of JSON Lines shows its records as written
        _open_text(ctl, sid, records, followFile=True)
        _text(ctl, sid, lambda text: text.get("following") is True)
        assert_error(ctl.request("session.overlay.expand", sid, mode="on"), "log page: expand works on a static page")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.expand", "session.overlay.reload", "session.overlay.search", "theme.set",
                    "field:tree.session.htmlOverlays")
def test_expand_lives_on_its_page_and_a_rebuild_keeps_it_and_the_search(ctl):
    path = _file(ctl, "kept.jsonl", RECORDS)
    found = assert_ok(ctl.request("theme.list"))
    sid = _new(ctl)
    try:
        _open_text(ctl, sid, path)
        _text(ctl, sid)
        assert_ok(ctl.request("session.overlay.expand", sid, mode="on"))
        # the page searches the text it shows: a key and its value are apart only once laid out
        assert_ok(ctl.request("session.overlay.search", sid, text='": '))
        _text(ctl, sid, lambda text: text.get("search", {}).get("matches") == 3)
        # a theme change and a reload rebuild the page, laid out, with its search
        other = next(name for name in found["themes"] if name != found.get("theme"))
        assert_ok(ctl.request("theme.set", name=other, dark="none"))
        _rebuilding(ctl, sid)
        assert_ok(ctl.request("session.overlay.reload", sid))
        text = _text(ctl, sid, lambda text: text.get("search", {}).get("matches") == 3)
        assert text.get("expand") is True, text
        assert_ok(ctl.request("session.overlay.close", sid))
        # the expand is the page's: the file opened again shows its records as written
        _open_text(ctl, sid, path)
        assert_absent(_text(ctl, sid), "expand")
    finally:
        ctl.request("session.close", sid)
        if found.get("sync"):
            ctl.request("theme.set", light=found["light"], dark=found["dark"])
        elif found.get("theme"):
            ctl.request("theme.set", name=found["theme"], dark="none")
        else:
            ctl.request("theme.set")


@pytest.mark.since("0.43.0")
@pytest.mark.covers("session.overlay.expand", "session.overlay.open", "field:tree.session.htmlOverlays")
def test_expand_reaches_a_pane_page_by_its_pane(ctl):
    path = _file(ctl, "pane.jsonl", RECORDS)
    sid = _new(ctl)
    try:
        assert_ok(ctl.request("session.split", sid, mode="on"))
        ctl.wait_mounted(sid, "right")
        _open_text(ctl, sid, path, pane="right")
        _text(ctl, sid)
        # the other pane and the session-wide slot hold no page
        for args in ({"pane": "left"}, {}):
            assert_error(ctl.request("session.overlay.expand", sid, mode="on", **args), "no overlay")
        for mode, state in [("on", "expanded"), ("toggle", "collapsed")]:
            response = ctl.request("session.overlay.expand", sid, mode=mode, pane="right")
            assert assert_ok(response) == {"id": sid, "text": state}, mode
            assert _text(ctl, sid).get("expand") is (True if state == "expanded" else None), mode
    finally:
        ctl.request("session.close", sid)


# -- ported ahead of the level: `session.overlay.expand` below 0.43.0 (ported_ahead)

test_expand_answers_the_state_it_left_below_the_level = ported_ahead(test_expand_answers_the_state_it_left)
test_expand_refusals_below_the_level = ported_ahead(test_expand_refusals)
test_expand_lives_on_its_page_and_a_rebuild_keeps_it_and_the_search_below_the_level = ported_ahead(
    test_expand_lives_on_its_page_and_a_rebuild_keeps_it_and_the_search
)
test_expand_reaches_a_pane_page_by_its_pane_below_the_level = ported_ahead(test_expand_reaches_a_pane_page_by_its_pane)
