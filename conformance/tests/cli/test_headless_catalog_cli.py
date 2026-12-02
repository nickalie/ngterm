"""What the CLI prints against a headless origin's catalog (upstream's agterm-server, `ngterm-headless` here): a
structural subcommand sent with `--op-id` and `--epoch` prints its receipt under the command's own output, a repeat
prints the same receipt alone and runs nothing, a refusal is the receipt on stderr, `catalog op` reads a receipt back
or fences an id it has not seen, and `version` names the server's catalog version. What an app with windows answers
is in test_remote_window_cli.py."""

import re

import pytest
from agterm_conformance import clock
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.plugin import Cli, Ctl
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.since("0.42.0"),
    pytest.mark.requires("posix-command-line", reason="the remote origin's sshd is POSIX only"),
    pytest.mark.requires("live-any-shell", reason="ngterm-headless runs every session Live, in any login shell"),
    pytest.mark.parametrize("remote_origin", ["headless"], indirect=True),
]


def _hello(origin):
    """The catalog's hello: its epoch and versions."""
    with origin.stream("catalog.subscribe") as stream:
        assert stream.reply.ok, stream.reply.raw
        stream.send({"kind": "hello", "hello": {"version": 1}})
        deadline = clock.monotonic() + 30
        while (remaining := deadline - clock.monotonic()) > 0:
            frame = stream.read(remaining)
            if frame.get("kind") == "hello":
                return frame["hello"]
        pytest.fail("no hello frame within 30s")


def _cli(adapter, remote_origin):
    if adapter.ctl_path is None:
        pytest.fail(f"{adapter.name} has no {adapter.ctl_name}: pass --ctl")
    return Cli(adapter.ctl_path, remote_origin.instance, adapter.ctl_name)


@pytest.mark.covers("cli:session new", "cli:catalog op", "field:result.receipt")
def test_an_operation_prints_its_receipt_and_catalog_op_reads_it_back(adapter, remote_origin):
    """Upstream's `SocketClient.formatReceipt`: the id, the outcome with the revision it reached, and the epoch."""
    cli, origin = _cli(adapter, remote_origin), Ctl(remote_origin.instance)
    epoch = _hello(origin)["epoch"]
    created = cli("session", "new", "--op-id", "cli-new", "--epoch", epoch)
    assert (created.returncode, created.stderr) == (0, ""), created
    sid, receipt = created.stdout.splitlines()
    assert re.fullmatch(rf"operation cli-new: applied at rev \d+ in epoch {re.escape(epoch)}", receipt), receipt
    before = session_ids(origin.tree())
    assert sid in before

    repeated = cli("session", "new", "--op-id", "cli-new", "--epoch", epoch)
    assert (repeated.returncode, repeated.stdout, repeated.stderr) == (0, f"{receipt}\n", ""), repeated
    assert session_ids(origin.tree()) == before
    looked = cli("catalog", "op", "cli-new")
    assert (looked.returncode, looked.stdout, looked.stderr) == (0, f"{receipt}\n", ""), looked
    assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("cli:session new", "cli:session split", "cli:catalog op")
def test_a_refused_or_fenced_operation_prints_its_receipt_as_the_error(adapter, remote_origin):
    cli, origin = _cli(adapter, remote_origin), Ctl(remote_origin.instance)
    epoch = _hello(origin)["epoch"]
    stale = cli("session", "new", "--op-id", "cli-stale", "--epoch", "an-old-epoch")
    refusal = f"the catalog is at epoch {epoch}; take its snapshot and send the command again"
    assert (stale.returncode, stale.stdout) == (1, ""), stale
    assert stale.stderr == f"error: operation cli-stale: refused in epoch {epoch}: {refusal}\n", stale.stderr

    sid = assert_ok(origin.request("session.new"))["id"]
    pinned = cli("session", "split", "visibility", "on", "--target", sid, "--op-id", "cli-pinned", "--epoch", epoch,
                 "--expect-panes", "00000000-0000-4000-8000-000000000000")
    assert (pinned.returncode, pinned.stdout) == (1, ""), pinned
    assert pinned.stderr == (f"error: operation cli-pinned: refused in epoch {epoch}: "
                             "the session's panes changed; take the catalog again\n"), pinned.stderr

    fenced = f"operation cli-late: fenced in epoch {epoch}, so it will not run\n"
    fence = cli("catalog", "op", "cli-late")
    assert (fence.returncode, fence.stdout, fence.stderr) == (0, fenced, ""), fence
    late = cli("session", "new", "--op-id", "cli-late", "--epoch", epoch)
    assert (late.returncode, late.stdout, late.stderr) == (1, "", f"error: {fenced}"), late
    assert_ok(origin.request("session.close", sid))


@pytest.mark.covers("cli:version", "version")
def test_version_names_the_servers_catalog_version(adapter, remote_origin):
    """Upstream's versions line, printed after the server's version when the server serves a catalog."""
    cli, origin = _cli(adapter, remote_origin), Ctl(remote_origin.instance)
    versions = _hello(origin)["versions"]
    result = cli("version")
    assert result.returncode == 0, result
    line = f"server: {versions['server']}, protocol: {versions['protocol']}, catalog: {versions['catalog']}"
    assert line in result.stdout.splitlines(), result.stdout


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:session wait")
def test_session_wait_returns_on_the_origins_own_status(adapter, remote_origin):
    """Upstream's server event ring (#999): `session wait` reads the origin's tree and events, so an agent on that host
    waits on its own sessions."""
    cli, origin = _cli(adapter, remote_origin), Ctl(remote_origin.instance)
    sid = assert_ok(origin.request("session.new"))["id"]
    assert_ok(origin.request("session.status", sid, status="active"))
    with cli.spawn("session", "wait", "--until", "completed", "--target", sid) as waiting:
        assert_ok(origin.request("session.status", sid, status="completed"))
        result = waiting.finish()
    assert (result.returncode, result.stdout, result.stderr) == (0, "completed\n", ""), result.argv
    assert_ok(origin.request("session.close", sid))


def _receipt_line(epoch, op_id):
    return re.compile(rf"operation {op_id}: (applied at rev \d+|no change) in epoch {re.escape(epoch)}")


def _once_then_repeat(cli, epoch, op_id, *argv):
    """`argv` sent with `op_id`: its own output, then its receipt; the repeat prints that receipt alone."""
    first = cli(*argv, "--op-id", op_id, "--epoch", epoch)
    assert (first.returncode, first.stderr) == (0, ""), first
    receipt = first.stdout.splitlines()[-1]
    assert _receipt_line(epoch, op_id).fullmatch(receipt), first.stdout
    repeated = cli(*argv, "--op-id", op_id, "--epoch", epoch)
    assert (repeated.returncode, repeated.stdout, repeated.stderr) == (0, f"{receipt}\n", ""), repeated
    return first.stdout.splitlines()[:-1]


@pytest.mark.since("0.43.0")
@pytest.mark.covers("cli:session restart", "cli:session duplicate", "cli:session convert", "cli:live kill",
                    "field:result.receipt")
def test_a_lifecycle_command_prints_its_receipt_and_its_repeat_runs_nothing(adapter, remote_origin, tmp_path):
    """Upstream's `CatalogOperationBook.receiptCommands` (#999): restart, Duplicate and Convert as Companion and a pane
    kill keep a receipt on the server, so a repeat after a lost reply answers it and changes nothing."""
    cli, origin = _cli(adapter, remote_origin), Ctl(remote_origin.instance)
    epoch = _hello(origin)["epoch"]
    sid = assert_ok(origin.request("session.new"))["id"]
    origin.wait_mounted(sid, "left")

    ran = tmp_path / "restart-ran"
    _once_then_repeat(cli, epoch, "cli-restart", "session", "restart", "--target", sid, "--pane", "left",
                      "--command", f"echo ran >> '{ran}'")
    wait_until(ran.exists)
    # the shell after the restart line reads this only once every restart's line ran, so a repeat would show here
    assert_ok(origin.request("session.type", sid, text=f"echo typed >> '{ran}'\n"))
    wait_until(lambda: ran.read_text().endswith("typed\n"))
    assert ran.read_text() == "ran\ntyped\n"

    before = set(session_ids(origin.tree()))
    _once_then_repeat(cli, epoch, "cli-duplicate", "session", "duplicate", "--companion", "--target", sid)
    duplicated = set(session_ids(origin.tree()))
    assert len(duplicated - before) == 1, (before, duplicated)
    # Convert prints the fresh parent's id alone, as upstream's `Convert.run`; --json carries the receipt
    convert = ("session", "convert", "--companion", "--target", sid, "--op-id", "cli-convert", "--epoch", epoch)
    first = cli(*convert, "--json")
    assert first.returncode == 0, first
    receipt = first.json()["result"]["receipt"]
    converted = set(session_ids(origin.tree()))
    assert converted - duplicated == {first.json()["result"]["parent"]}, (duplicated, converted)
    repeated = cli(*convert, "--json")
    assert (repeated.returncode, repeated.json()["result"]) == (0, {"receipt": receipt}), repeated
    plain = cli(*convert)
    assert (plain.returncode, plain.stderr) == (0, ""), plain
    assert set(session_ids(origin.tree())) == converted

    assert_ok(origin.request("session.split", sid, mode="on"))
    origin.wait_mounted(sid, "right")
    _once_then_repeat(cli, epoch, "cli-kill", *cli.vocabulary.cli("live", "kill"), "--target", sid, "--pane", "right",
                      "--force")
    origin.wait_tree(lambda tree: "right" not in {s["kind"] for s in find_session(tree, sid)["surfaces"]})
    assert set(session_ids(origin.tree())) == converted
    for made in [*(converted - before), sid]:
        if made in session_ids(origin.tree()):
            assert_ok(origin.request("session.close", made))
