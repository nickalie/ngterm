"""`live attach` to a host whose ssh refuses the viewer, over the harness's own sshd (`remote_origin`): the origin
refuses the viewer's key, or answers with a host key other than the one the viewer knows. The attach fails with ssh's
own words, as upstream's `remoteTree` returns them, makes no row and no `remote.opened`, and leaves the viewer's
known_hosts as it was. `ngtermctl live attach` prints the same error and exits 1.

Each test changes the private ssh client's files and puts them back after. No attach in this module succeeds first,
so no ssh connection the app pools can carry a later attach past the check."""

import shutil

import pytest
from agterm_conformance.loopback_ssh import new_key
from agterm_conformance.match import assert_ok, sessions
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.remote_origin import BOTH_ORIGINS, ssh_bound_request
from agterm_conformance.wait import PAGE_LIMIT

pytestmark = [
    pytest.mark.requires("posix-origin", reason="the origin is behind a real sshd"),
    pytest.mark.requires("live-sessions", "live-any-shell", any=True, reason="the origin's sessions must be Live"),
    BOTH_ORIGINS,
]

AUTH_REFUSED = "Permission denied (publickey)."
HOST_KEY_REFUSED = "Host key verification failed."


def _origin_session(origin):
    sid = assert_ok(origin.request("session.new", name="refused"))["id"]
    origin.wait_mounted(sid, "left")
    origin.wait_response(
        origin.vocabulary.command("live.tree"), None,
        lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
    )
    return sid


def _assert_refused(remote_origin, viewer, adapter, sid, last_line, *also):
    """The protocol and the CLI refuse the attach with ssh's words, whose last line ends with `last_line` (ssh may put
    the destination before it); nothing is attached."""
    cursor = viewer.events_baseline()
    before = [node["id"] for node in sessions(viewer.tree())]
    reply = ssh_bound_request(viewer, "live.attach", sid, host=remote_origin.host)
    assert not reply.ok, reply.raw
    lines = reply.error.splitlines()
    assert lines[-1].endswith(last_line), reply.error
    for line in also:
        assert line in lines, reply.error

    cli = Cli(adapter.ctl_path, viewer.instance, adapter.ctl_name)
    printed = cli(*cli.vocabulary.cli("live", "attach", remote_origin.host, sid))
    assert (printed.returncode, printed.stdout) == (1, ""), printed
    # by lines: ssh ends its lines with CR LF, which the CLI's text-mode read turns into LF
    assert printed.stderr.endswith("\n") and printed.stderr.splitlines() == f"error: {reply.error}".splitlines()

    assert [node["id"] for node in sessions(viewer.tree())] == before
    logged = assert_ok(viewer.request(
        "events.read", run=cursor.run, after=str(cursor.after), kinds=["remote.opened"], limit=PAGE_LIMIT
    ))["events"]["items"]
    assert logged == []


@pytest.mark.covers("live.attach", "cli:live attach", "events.read")
def test_an_origin_that_refuses_the_viewers_key_refuses_the_attach_in_ssh_words(remote_origin, remote_viewer, adapter):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    identity = remote_origin.client.identity
    saved = identity.parent / "saved-identity"
    saved.mkdir()
    for path in (identity, identity.with_suffix(".pub")):
        shutil.copy2(path, saved / path.name)
        path.unlink()
    try:
        new_key(identity, "a key the origin never authorized")
        _assert_refused(remote_origin, remote_viewer, adapter, sid, AUTH_REFUSED)
    finally:
        for path in (identity, identity.with_suffix(".pub")):
            shutil.copy2(saved / path.name, path)
        shutil.rmtree(saved)
        assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("live.attach", "cli:live attach", "events.read")
def test_an_origin_whose_host_key_changed_refuses_the_attach_and_keeps_known_hosts(
    remote_origin, remote_viewer, adapter, tmp_path
):
    origin = Ctl(remote_origin.instance)
    sid = _origin_session(origin)
    known_hosts = remote_origin.client.known_hosts
    kept = known_hosts.read_text()
    other = new_key(tmp_path / "other_host_key", "another machine")
    changed = f"{remote_origin.host} {' '.join(other.split()[:2])}\n"
    known_hosts.write_text(changed)
    try:
        _assert_refused(
            remote_origin, remote_viewer, adapter, sid, HOST_KEY_REFUSED,
            "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @",
        )
        assert known_hosts.read_text() == changed
    finally:
        known_hosts.write_text(kept)
        assert_ok(origin.request("session.close", sid))
