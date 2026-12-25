"""`ngtermctl` drives a session that a Live relaunch brings back while no window shows it yet: mail, typed text, screen
reads and the cursor column reach the programs of its main pane and of its shown split, through their running live
sessions. The programs get exactly the typed bytes, the session starts no terminal, and a later click shows the
output. Upstream starts every restored pane at launch; this build starts a pane only when its session is first shown."""

import sys
import uuid
from pathlib import Path

import pytest
from agterm_conformance.match import assert_ok, find_session
from agterm_conformance.plugin import Cli
from agterm_conformance.wait import MOUNTED_FIELD, wait_until

pytestmark = [
    pytest.mark.since("0.40.0"),
    pytest.mark.requires("posix-command-line", reason="the panes run cat with a POSIX redirect"),
    pytest.mark.requires(
        "live-sessions",
        "live-any-shell",
        any=True,
        reason="needs panes in live sessions, which upstream creates only for a zsh or fish login shell",
    ),
]

UNICODE = "héllo wörld ✓ 日本語 🦀"
# Short lines: the terminal's canonical mode keeps at most 4095 bytes on one line.
LONG = "".join(f"{n:04d} {'x' * 90}\n" for n in range(120))


def _surface(tree, sid, kind):
    return next(s for s in find_session(tree, sid)["surfaces"] if s["kind"] == kind)


def _wait_running(ctl, sid, *panes):
    vocabulary = ctl.vocabulary

    def running(response):
        rows = assert_ok(response)[vocabulary.result_key]["entries"]
        observed = {row["pane"]: row["observation"] for row in rows if row.get("sessionID") == sid}
        return all(observed.get(pane) == "running" for pane in panes)

    ctl.wait_response(vocabulary.command("live.list"), None, running)


def _run_cat(ctl, sid, pane, out: Path):
    """Starts `cat` in `pane`, which writes all that the pane gets to `out`, and waits until it runs."""
    assert_ok(ctl.request("session.type", sid, pane=pane, text=f"exec cat > '{out}'\n"))
    wait_until(lambda: out.exists())


def _relaunched_unshown(launch, tmp_path):
    """A shown session and a Live session whose main pane and shown split run cat; after a relaunch the window shows
    the first, so the second has no terminal. The control client, the unshown session, its two pane ids and the files
    that its two cats write."""
    ctl = launch(settings={"restoreMode": "live"})
    shown = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(shown, "left")
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.split", sid, mode="on"))
    tree = ctl.wait_mounted(sid, "right")
    left, right = _surface(tree, sid, "left")["paneID"], _surface(tree, sid, "right")["paneID"]
    outs = {"left": tmp_path / "left.out", "right": tmp_path / "right.out"}
    _wait_running(ctl, sid, "left", "right")
    for pane, out in outs.items():
        _run_cat(ctl, sid, pane, out)
    assert_ok(ctl.request("session.select", shown))

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(shown, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid) is not None)
    _wait_running(ctl, sid, "left", "right")
    return ctl, sid, left, right, outs


def _mounts(ctl, sid):
    node = find_session(ctl.tree(), sid)
    return {pane: node.get(field) for pane, field in MOUNTED_FIELD.items()}


def _ok(result):
    assert (result.returncode, result.stderr) == (0, ""), result
    return result.stdout


def _wait_bytes(out: Path, expected: str):
    def written():
        assert out.read_bytes() == expected.encode(), out.read_bytes()[-200:]
        return True

    wait_until(written)


def _wait_drawn(cli, *args):
    """Polls a `session text` read until five in a row are equal: no more echo comes to the screen."""
    reads = []

    def still():
        reads.append(_ok(cli("session", "text", *args)))
        return len(reads) >= 5 and len(set(reads[-5:])) == 1

    wait_until(still)


def _wait_read(cli, needles, *args):
    """Polls a `session text` read until it holds each of `needles`: the screen parses the echo after cat writes it."""
    read = []

    def holds():
        read[:] = [_ok(cli("session", "text", *args))]
        assert all(needle in read[0] for needle in needles), read[0][-400:]
        return True

    wait_until(holds)
    return read[0]


@pytest.mark.covers(
    "cli:msg send",
    "cli:session type",
    "cli:session text",
    "cli:surface cursor",
    "behavior:restore.live-session-survives-relaunch",
)
def test_ngtermctl_drives_the_programs_of_an_unshown_session_after_a_relaunch(launch, adapter, tmp_path):
    ctl, sid, left, right, outs = _relaunched_unshown(launch, tmp_path)
    cli = Cli(adapter.ctl_path, ctl.instance, adapter.ctl_name)
    mounts = _mounts(ctl, sid)

    for address in (f"{sid}:left", f"{sid}:{left}", f"{sid}:right", f"{sid}:{right}"):
        uuid.UUID(_ok(cli("msg", "send", f"to {address}", "--to", address)).strip())
    tree = ctl.tree()
    assert (_surface(tree, sid, "left")["pendingMessages"], _surface(tree, sid, "right")["pendingMessages"]) == (2, 2)

    marker = uuid.uuid4().hex[:12]
    typed = f"first {marker}\n\tsecond line\nthird\n"
    assert _ok(cli("session", "type", typed, "--target", sid)) == "ok\n"
    _wait_bytes(outs["left"], typed)
    _ok(cli("session", "type", "--stdin", "--target", sid, input=UNICODE + "\n"))
    _ok(cli("session", "type", "--stdin", "--target", sid, "--pane-id", left, input=LONG))
    _wait_bytes(outs["left"], typed + UNICODE + "\n" + LONG)

    _ok(cli("session", "type", f"split {marker}\n", "--target", sid, "--pane", "right"))
    _ok(cli("session", "type", UNICODE + "\n", "--target", sid, "--pane-id", right))
    _wait_bytes(outs["right"], f"split {marker}\n{UNICODE}\n")

    # macOS drops the echo of input that comes faster than its terminal's output is read, never the input
    if sys.platform != "darwin":
        _wait_read(cli, ["0119 "], "--target", sid, "--pane", "left")
    _wait_drawn(cli, "--target", sid, "--pane", "left")
    # wider than the pane, which is half of the window: a read joins its rows and counts them as one line
    last = f"last {marker} {'x' * 90}"
    _ok(cli("session", "type", f"\n{last}\n", "--target", sid))
    _wait_bytes(outs["left"], f"{typed}{UNICODE}\n{LONG}\n{last}\n")
    _wait_read(cli, [last], "--target", sid, "--pane", "left")
    _wait_read(cli, [f"first {marker}", UNICODE, "0000 "], "--target", sid, "--pane", "left", "--all")
    _wait_read(cli, [f"split {marker}"], "--target", sid, "--pane-id", right, "--all")

    _ok(cli("session", "type", "abc", "--target", sid))
    wait_until(lambda: _ok(cli("surface", "cursor", "--target", sid, "--pane-id", left)) == "3\n")
    tail = _ok(cli("session", "text", "--target", sid, "--pane", "left", "--lines", "2"))
    assert tail.splitlines() == [last, "abc"], tail
    assert _mounts(ctl, sid) == mounts, "the CLI did not start the session's terminals"

    assert_ok(ctl.request("session.select", sid))
    ctl.wait_mounted(sid, "left", "right")
    ctl.wait_text(sid, rf"first {marker}", pane="left", all=True)
    ctl.wait_text(sid, rf"split {marker}", pane="right", all=True)
    assert _ok(cli("session", "text", "--target", sid, "--pane", "left", "--lines", "2")) == tail, "the same text"
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.45.0")
@pytest.mark.covers("cli:session type", "cli:session text", "cli:msg send")
def test_a_split_and_scratch_hidden_in_an_unshown_session_take_mail_but_no_typed_text(launch, adapter):
    ctl = launch(settings={"restoreMode": "live"})
    shown = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(shown, "left")
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("session.split", sid, mode="on"))
    split = _surface(ctl.wait_mounted(sid, "right"), sid, "right")["paneID"]
    assert_ok(ctl.request("session.scratch", sid, mode="on"))
    ctl.wait_mounted(sid, "scratch")
    _wait_running(ctl, sid, "left", "right", "scratch")
    assert_ok(ctl.request("session.scratch", sid, mode="off"))
    assert_ok(ctl.request("session.focus", sid, pane="left"))
    assert_ok(ctl.request("session.split", sid, mode="off"))
    ctl.wait_tree(lambda tree: find_session(tree, sid)["split"] is False)
    assert_ok(ctl.request("session.select", shown))

    ctl = launch.relaunch(ctl)
    ctl.wait_mounted(shown, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid) is not None)
    _wait_running(ctl, sid, "left", "right", "scratch")
    cli = Cli(adapter.ctl_path, ctl.instance, adapter.ctl_name)
    mounts = _mounts(ctl, sid)
    for pane in ("right", "scratch"):
        uuid.UUID(_ok(cli("msg", "send", f"to {pane}", "--to", f"{sid}:{pane}")).strip())
    for args in (("--pane", "right"), ("--pane-id", split)):
        refused = cli("session", "type", "x", "--target", sid, *args)
        assert (refused.returncode, refused.stdout, refused.stderr) == (1, "", "error: session not realized\n")
        refused = cli("session", "text", "--target", sid, *args)
        assert (refused.returncode, refused.stdout, refused.stderr) == (1, "", "error: session not realized\n")
    for command in (("session", "type", "x"), ("session", "text")):
        refused = cli(*command, "--target", sid, "--pane", "scratch")
        assert (refused.returncode, refused.stderr) == (1, "error: session has no scratch terminal\n")
    assert _ok(cli("session", "type", "echo main-pane\n", "--target", sid)) == "ok\n"
    wait_until(lambda: "main-pane" in _ok(cli("session", "text", "--target", sid, "--pane", "left")))
    assert _mounts(ctl, sid) == mounts, "the refusals did not start the hidden panes"
    assert_ok(ctl.request("session.close", sid))
