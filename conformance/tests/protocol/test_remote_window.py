"""What an app with windows answers about remote windows without Live sessions and before any ssh
(`test_remote_window_mirror.py` opens a remote window over ssh): it serves its windows' catalogs only in Live sessions
mode, so a hello, a catalog lookup and an operation id are refused with the reason (a command that takes no operation
id refuses it for that instead); `window.remote.open` checks its host before any ssh, and the detach commands act only
on a remote window's rows. The module shares one instance and changes nothing in it."""

import pytest
from agterm_conformance.client import NoResponse
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids, window_ids
from agterm_conformance.ported_ahead import ported_ahead

UNKNOWN = "zzzz"
# The machine's name opens the refusal: upstream's Mac says its own, the Rust build its host name.
NOT_LIVE = " does not run Live sessions, which a remote window needs"

pytestmark = pytest.mark.since("0.42.0")


def _new(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    ctl.wait_mounted(sid, "left")
    return sid


def _not_live(response):
    assert response.ok is False, response.raw
    assert response.error.endswith(NOT_LIVE) and len(response.error) > len(NOT_LIVE), response.error


@pytest.mark.covers("catalog.subscribe")
def test_without_live_sessions_a_windows_hello_is_refused_for_good(ctl):
    """The stream opens; the hello naming a window gets a final refusal with the reason, and the stream ends."""
    window = window_ids(ctl.request("window.list"))[0]
    with ctl.stream("catalog.subscribe") as stream:
        assert_ok(stream.reply)
        stream.send({"kind": "hello", "hello": {"version": 1, "window": window}})
        frame = stream.read()
        assert (frame["kind"], frame["final"]) == ("refused", True), frame
        assert frame["reason"].endswith(NOT_LIVE), frame
        with pytest.raises(NoResponse):
            stream.read()


@pytest.mark.covers("catalog.op")
@pytest.mark.parametrize(
    ("target", "args", "error"),
    [
        pytest.param(None, {}, "catalog.op requires an operation id", id="no-id"),
        pytest.param("  ", {}, "catalog.op requires an operation id", id="blank-id"),
        pytest.param("a b", {}, "catalog.op requires an operation id", id="spaced-id"),
        pytest.param("x" * 129, {}, "catalog.op requires an operation id", id="long-id"),
        pytest.param("op-1", {"epoch": "E"}, "catalog.op takes epoch and rev together", id="epoch-alone"),
        pytest.param("op-1", {"rev": 3}, "catalog.op takes epoch and rev together", id="rev-alone"),
    ],
)
def test_catalog_op_checks_its_arguments_first(ctl, target, args, error):
    assert_error(ctl.request("catalog.op", target, **args), error)


@pytest.mark.covers("catalog.op")
@pytest.mark.parametrize("args", [{}, {"epoch": "E", "rev": 3}], ids=["id-alone", "with-position"])
def test_without_live_sessions_catalog_op_is_refused(ctl, args):
    _not_live(ctl.request("catalog.op", "op-1", window=window_ids(ctl.request("window.list"))[0], **args))


@pytest.mark.covers("field:result.receipt", "session.rename", "workspace.new")
def test_without_live_sessions_an_operation_id_is_refused_and_nothing_runs(ctl):
    """An operation id asks for a receipt, which an app with windows keeps only in Live sessions mode: it refuses the
    id before the command runs, so no answer reads as a durable one."""
    sid = _new(ctl)
    before = ctl.tree()
    name = find_session(before, sid)["name"]
    for cmd, target, args in [
        ("session.rename", sid, {"name": "renamed"}),
        ("workspace.new", None, {"name": "made"}),
    ]:
        response = ctl.request(cmd, target, opID="op-1", epoch="E", **args)
        _not_live(response)
        assert response.result is None, response.raw
    after = ctl.tree()
    assert find_session(after, sid)["name"] == name
    assert session_ids(after) == session_ids(before)
    assert len(after["tree"]["workspaces"]) == len(before["tree"]["workspaces"])
    assert_ok(ctl.request("session.close", sid))


@pytest.mark.since("0.47.0")
@pytest.mark.covers("tree", "session.status")
def test_a_command_without_receipts_refuses_an_operation_id_before_the_live_sessions_check(ctl):
    """A command that takes no operation id says so before the Live sessions check, and does not run."""
    sid = _new(ctl)
    before = find_session(ctl.tree(), sid)
    for cmd, target, args in [("tree", None, {}), ("session.status", sid, {"status": "active"})]:
        response = ctl.request(cmd, target, opID="op-1", epoch="E", **args)
        assert_error(response, f"{cmd} takes no operation id")
        assert response.result is None, response.raw
    assert find_session(ctl.tree(), sid).get("status") == before.get("status")
    assert_ok(ctl.request("session.close", sid))


test_a_command_without_receipts_refuses_an_operation_id_below_the_level = ported_ahead(
    test_a_command_without_receipts_refuses_an_operation_id_before_the_live_sessions_check
)


@pytest.mark.covers("window.remote.open")
@pytest.mark.parametrize(
    ("args", "error"),
    [
        pytest.param({}, "window.remote.open requires a host", id="no-host"),
        pytest.param({"host": "   "}, "window.remote.open requires a host", id="blank-host"),
        pytest.param({"host": "-oProxyCommand=x"}, "window.remote.open: not a host ssh can be given", id="option"),
        pytest.param({"host": "a b"}, "window.remote.open: not a host ssh can be given", id="spaced"),
    ],
)
def test_remote_open_checks_its_host_before_any_ssh(ctl, args, error):
    """`test_remote_window_mirror.py` covers a successful open."""
    before = window_ids(ctl.request("window.list"))
    assert_error(ctl.request("window.remote.open", **args), error)
    assert window_ids(ctl.request("window.list")) == before


@pytest.mark.covers("window.remote.dismiss", "session.detach", "workspace.detach")
@pytest.mark.parametrize("cmd", ["window.remote.dismiss", "session.detach", "workspace.detach"])
def test_a_local_windows_rows_are_not_detached(ctl, cmd):
    before = session_ids(ctl.tree())
    assert_error(ctl.request(cmd, "active"), f"{cmd} acts only on a remote window")
    assert session_ids(ctl.tree()) == before


@pytest.mark.covers("session.detach")
def test_session_detach_resolves_its_targets_first(ctl):
    assert_error(ctl.request("session.detach", UNKNOWN), f"no such session: {UNKNOWN}")
    assert_error(ctl.request("session.detach", targets=[]), "session.detach requires at least one --target")


@pytest.mark.covers("workspace.detach")
def test_workspace_detach_resolves_its_target_first(ctl):
    assert_error(ctl.request("workspace.detach", UNKNOWN), f"no such workspace: {UNKNOWN}")


@pytest.mark.covers("session.reattach", "workspace.reattach")
@pytest.mark.parametrize(
    ("cmd", "noun"), [("session.reattach", "detached session"), ("workspace.reattach", "detached workspace")]
)
def test_a_reattach_names_a_detached_row(ctl, cmd, noun):
    """A hidden row is never `active`, and a local window has detached none."""
    needs_id = f"{cmd} requires a {noun}'s id"
    for target in (None, "active", "ACTIVE", "  "):
        assert_error(ctl.request(cmd, target), needs_id)
    assert_error(ctl.request(cmd, UNKNOWN), f"no such {noun}: {UNKNOWN}")
    (sid, *_rest) = session_ids(ctl.tree())
    assert_error(ctl.request(cmd, sid), f"no such {noun}: {sid}")
