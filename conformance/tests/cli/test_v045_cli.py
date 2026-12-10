"""The subcommands and options upstream added from v0.43.0 to v0.45.0 (`session undo`, `session overlay files|expand`,
`update check`, `paste receive`, and `session new --remote`, `window remote open --origin-window`, `session move
--parent|--top-level`, `session paste --stdin`), for what each refuses before anything is sent and for the server
refusals that change nothing. Nothing here reaches ssh or the update feed: `update check` and `paste receive` run only
for their help, their parse errors and, where the build claims `own-updater`, the refusal of a build without an
update feed."""

import re

import pytest
from agterm_conformance.ported_ahead import ported_ahead

PLACEMENT = "--remote takes no --parent, --workspace, --create-workspace, --after or --before"
CREATION = "--remote takes no --wait, --name, --no-select, --tint or --op-id"


def _usage(result, message=None):
    """Refused before anything is sent: exit 64, `Error: ...` and the usage line on stderr."""
    assert (result.returncode, result.stdout) == (64, ""), (result.argv, result.returncode, result.stderr)
    assert result.stderr.startswith(f"Error: {message}\n" if message else "Error: "), result.stderr
    assert f"\nUsage: {result.program} " in result.stderr, result.stderr


def _refused(result, error):
    """A server refusal: exit 1, `error: <text>` on stderr, nothing on stdout."""
    assert (result.returncode, result.stdout, result.stderr) == (1, "", f"error: {error}\n"), result.argv


def _lists(cli, leaf):
    *groups, name = leaf.split()
    listing = cli.local(*groups, "--help")
    assert (listing.returncode, listing.stderr) == (0, ""), leaf
    assert re.search(rf"^  {name}\s", listing.stdout, re.MULTILINE), listing.stdout
    own = cli.local(*groups, name, "--help")
    assert (own.returncode, own.stderr) == (0, ""), leaf
    assert f"USAGE: {own.program} {leaf}" in own.stdout, own.stdout
    return own.stdout


def _options(help_text, *options):
    for option in options:
        assert re.search(rf"^  {re.escape(option)}\s", help_text, re.MULTILINE), help_text


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:session undo", "cli:session overlay files", "cli:session overlay expand", "cli:update check",
                    "cli:session new", "cli:session move")
def test_help_lists_the_v043_subcommands_and_options(cli):
    for leaf in ("session undo", "session overlay files", "session overlay expand", "update check"):
        _lists(cli, leaf)
    root = cli.local("--help").stdout
    assert re.search(r"^  update\s", root, re.MULTILINE), root
    _options(cli.local("session", "new", "--help").stdout, "--remote <remote>", "--origin-window <origin-window>")
    _options(cli.local("session", "move", "--help").stdout, "--parent <parent>", "--index <index>")


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:paste receive", "cli:session move")
def test_help_lists_paste_receive_and_the_top_level_move(cli):
    _lists(cli, "paste receive")
    assert re.search(r"^  paste\s", cli.local("--help").stdout, re.MULTILINE)
    _options(cli.local("session", "move", "--help").stdout, "--top-level")


@pytest.mark.since("0.45.0")
@pytest.mark.covers("cli:session paste")
def test_help_lists_the_text_paste(cli):
    _options(cli.local("session", "paste", "--help").stdout, "--stdin", "--pane-id <pane-id>")


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:paste receive")
def test_paste_receive_takes_no_connection_options(cli):
    """Local-only: it never opens the control socket."""
    for option in ("--socket", "--json"):
        _usage(cli.local("paste", "receive", option))


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:update check")
def test_update_check_takes_no_window(cli):
    _usage(cli("update", "check", "--window", "active"))


@pytest.mark.since("0.43.0")
@pytest.mark.requires("own-updater", reason="upstream's release bundle carries a Sparkle feed")
@pytest.mark.covers("cli:update check", "cli:version", "update.check", "version")
def test_update_check_on_a_build_without_a_feed_is_refused_and_version_prints_no_schedule(cli):
    """The suite's build has no update feed: the check is refused before any feed is asked, and `version` prints no
    `updates:` line."""
    _refused(cli("update", "check"), "update checks are off: this build has no update feed")
    version = cli("version")
    assert (version.returncode, version.stderr) == (0, ""), version
    assert version.stdout.strip() and "updates:" not in version.stdout, version.stdout


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:session undo", "session.undo")
def test_session_undo_needs_its_undo_id(cli):
    _usage(cli("session", "undo"))
    _refused(cli("session", "undo", "--target", "zzz"), "invalid undo id: zzz")


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:session overlay files", "cli:session overlay expand")
@pytest.mark.parametrize(
    ("argv", "message"),
    [
        pytest.param(["files", "--go", ""], "--go needs a file number or path", id="files-empty"),
        pytest.param(["files"], None, id="files-no-go"),
        pytest.param(["expand", "maybe"], "mode must be on, off or toggle", id="expand-mode"),
        pytest.param(["expand"], None, id="expand-no-mode"),
    ],
)
def test_the_page_steps_refuse_before_sending(cli, argv, message):
    _usage(cli("session", "overlay", *argv), message)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:session new")
@pytest.mark.parametrize(
    ("extra", "message"),
    [
        pytest.param(["--origin-window", "w1"], "--origin-window requires --remote", id="origin-window-alone"),
        pytest.param(["--remote", "mac", "--parent", "p1"], PLACEMENT, id="parent"),
        pytest.param(["--remote", "mac", "--workspace", "w"], PLACEMENT, id="workspace"),
        pytest.param(["--remote", "mac", "--after", "a"], PLACEMENT, id="after"),
        pytest.param(["--remote", "mac", "--name", "n"], CREATION, id="name"),
        pytest.param(["--remote", "mac", "--no-select"], CREATION, id="no-select"),
        pytest.param(["--remote", "mac", "--tint", "red"], CREATION, id="tint"),
    ],
)
def test_session_new_remote_refuses_what_the_row_cannot_carry(cli, extra, message):
    _usage(cli("session", "new", *extra), message)


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:session new", "session.remote.new")
def test_session_new_remote_reaches_the_app_which_checks_the_host(cli):
    _refused(cli("session", "new", "--remote=-oProxyCommand=x"), "session.remote.new: not a host ssh can be given")


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:window remote open", "window.remote.open")
def test_window_remote_open_takes_an_origin_window(cli):
    """Upstream's #1018: the option names one of a desktop host's windows, and the app checks the host first."""
    _options(cli.local("window", "remote", "open", "--help").stdout, "--origin-window <origin-window>")
    _usage(cli("window", "remote", "open", "--origin-window", "6f1c"))
    _refused(
        cli("window", "remote", "open", "a b", "--origin-window", "6f1c"),
        "window.remote.open: not a host ssh can be given",
    )


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:session move")
@pytest.mark.parametrize(
    ("extra", "message"),
    [
        pytest.param(["--index", "1"], "--index requires --parent", id="index-alone"),
        pytest.param(["--parent", "p2", "w1"], "--parent takes no workspace, --to, --after or --before", id="workspace"),
        pytest.param(["--parent", "p2", "--to", "up"], "--parent takes no workspace, --to, --after or --before",
                     id="to"),
        pytest.param(["--parent", "p2", "--target", "c1", "--target", "c2"], "--parent moves one session",
                     id="batch"),
    ],
)
def test_session_move_parent_refuses_conflicting_options(cli, extra, message):
    _usage(cli("session", "move", *extra), message)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:session move")
@pytest.mark.parametrize(
    ("extra", "message"),
    [
        pytest.param(["--parent", "p2"], "--top-level takes no --parent, --index or --to", id="parent"),
        pytest.param(["--to", "up"], "--top-level takes no --parent, --index or --to", id="to"),
        pytest.param(["w1", "--after", "a"], "--top-level takes one of a workspace, --after or --before",
                     id="two-placements"),
        pytest.param(["--target", "c1", "--target", "c2"], "--top-level moves one session", id="batch"),
    ],
)
def test_session_move_top_level_refuses_conflicting_options(cli, extra, message):
    _usage(cli("session", "move", "--top-level", *extra), message)


@pytest.mark.since("0.45.0")
@pytest.mark.covers("cli:session paste")
def test_session_paste_text_refuses_before_sending(cli):
    _usage(cli("session", "paste", "--pane-id", "T"), "--pane-id requires --stdin")
    _usage(cli("session", "paste", "--stdin", input=""), "stdin is empty: nothing to paste")


@pytest.mark.since("0.45.0")
@pytest.mark.covers("cli:session paste", "session.paste.text")
def test_session_paste_stdin_pastes_into_the_pane_its_token_names(cli, ctl):
    """`session paste --stdin --pane-id` pastes its input into the split and prints `ok`."""
    from agterm_conformance.match import assert_ok, find_session

    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        ctl.wait_mounted(sid, "left")
        assert_ok(ctl.request("session.split", sid, mode="on"))
        tree = ctl.wait_mounted(sid, "right")
        (split,) = [node["paneID"] for node in find_session(tree, sid)["surfaces"] if node["kind"] == "right"]
        marker = "pasted-from-stdin"
        result = cli("session", "paste", "--stdin", "--target", sid, "--pane-id", split, input=marker)
        assert (result.returncode, result.stdout, result.stderr) == (0, "ok\n", ""), result.argv
        ctl.wait_text(sid, marker, pane="right")
    finally:
        ctl.request("session.close", sid)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:session move", "session.companion.promote", "session.companion.move")
def test_session_move_top_level_promotes_and_parent_nests_a_top_level_session(cli, ctl):
    """`session move --top-level` makes a companion top-level after its group, `--parent` takes a top-level session
    with its companions, and a plain move of a companion names both forms."""
    from agterm_conformance.match import assert_ok, find_session, session_ids

    wid = assert_ok(ctl.request("workspace.new", name="cli-promote"))["id"]
    try:
        first, second = (assert_ok(ctl.request("session.new", workspace=wid, noSelect=True))["id"] for _ in range(2))
        companion = assert_ok(ctl.request("session.companion.new", first, noSelect=True))["id"]
        _refused(cli("session", "move", "--target", companion, "--after", second),
                 "a companion moves only among its siblings; use --parent to move it under another session, "
                 "or --top-level to make it a top-level session")
        result = cli("session", "move", "--target", companion, "--top-level")
        assert (result.returncode, result.stdout, result.stderr) == (0, "ok\n", ""), result.argv
        assert "parent" not in find_session(ctl.tree(), companion)
        assert session_ids(ctl.tree(), wid) == [first, companion, second]
        _refused(cli("session", "move", "--target", first, "--top-level"), "not a companion")

        result = cli("session", "move", "--target", first, "--parent", second, "--json")
        assert (result.returncode, result.stderr) == (0, ""), result.argv
        assert find_session(ctl.tree(), first)["parent"] == second
        assert session_ids(ctl.tree(), wid) == [companion, second, first]
    finally:
        ctl.request("workspace.delete", wid)


# -- ported ahead of the level: the companion promotion and the top-level nest below 0.44.0 (ported_ahead)

test_session_move_top_level_promotes_and_parent_nests_below_the_level = ported_ahead(
    test_session_move_top_level_promotes_and_parent_nests_a_top_level_session
)

# -- ported ahead of the level: `session paste --stdin` below 0.45.0 (ported_ahead)

test_session_paste_stdin_pastes_into_the_pane_its_token_names_below_the_level = ported_ahead(
    test_session_paste_stdin_pastes_into_the_pane_its_token_names
)

# -- ported ahead of the level: `session overlay files|expand` and `update check` below 0.43.0 (ported_ahead)

test_the_page_steps_refuse_before_sending_below_the_level = ported_ahead(test_the_page_steps_refuse_before_sending)
test_update_check_takes_no_window_below_the_level = ported_ahead(test_update_check_takes_no_window)
test_update_check_without_a_feed_is_refused_below_the_level = ported_ahead(
    test_update_check_on_a_build_without_a_feed_is_refused_and_version_prints_no_schedule
)
