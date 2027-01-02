"""The `agterm-peer` tests' harness, host-free: the loopback machine's sshd and ssh client configs reach nothing of the
account's, and the stand-in agterm answers as upstream does (`fake_agterm`), run as the ssh session would run it."""

import base64
import io
import json
import os
import select
import signal
import subprocess
import sys
import uuid
from types import SimpleNamespace

import pytest
from agterm_conformance import clock, fake_agterm, loopback_ssh
from agterm_conformance.loopback_ssh import LoopbackMachine, SshClient, find_program, new_key

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the loopback machine is POSIX only")


def test_the_sshd_config_listens_on_loopback_alone_and_takes_keys_only(tmp_path):
    machine = LoopbackMachine(tmp_path, "box", "ssh-ed25519 AAAA test")
    machine.port = 2222
    text = machine._config_text(tmp_path / "hk", tmp_path / "ak", tmp_path / "force")
    lines = text.splitlines()
    assert "ListenAddress 127.0.0.1" in lines and "Port 2222" in lines
    assert {"AuthenticationMethods publickey", "PasswordAuthentication no", "KbdInteractiveAuthentication no"} <= set(
        lines
    )
    assert {"PermitUserRC no", "PermitUserEnvironment no"} <= set(lines)
    assert f'AuthorizedKeysFile "{tmp_path / "ak"}"' in lines
    assert f"ForceCommand {tmp_path / 'force'}" in lines
    # the shell sshd starts the forced command with reads the machine's startup files, not the account's
    assert f'SetEnv "HOME={machine.home}"' in lines


COMMAND = """'/bin/sh' '-c' 'echo "$HOME"; echo "$PATH"; echo "${LEAK:-none}"'"""


def test_the_forced_command_runs_the_clients_command_in_the_machines_home_and_nothing_inherited(
    tmp_path, monkeypatch
):
    # the startup files of the account's shell can set PATH; `/bin/sh -c` reads none
    monkeypatch.setattr(loopback_ssh, "_account", lambda: SimpleNamespace(pw_name="me", pw_shell="/bin/sh"))
    machine = LoopbackMachine(tmp_path, "box", "key")
    script = machine._write_force_command()
    result = subprocess.run(
        [script],
        # quoted for any login shell, as the viewer's lines are
        env={"SSH_ORIGINAL_COMMAND": COMMAND, "LEAK": "x", "HOME": "/caller", "PATH": "/caller/bin:/usr/bin:/bin"},
        capture_output=True,
        text=True,
        check=True,
    )
    assert result.stdout.splitlines() == [str(machine.home), "/usr/bin:/bin", "none"]


def test_the_ssh_stand_in_reads_only_its_own_config(tmp_path):
    keygen = subprocess.run(["sh", "-c", "command -v ssh-keygen"], capture_output=True, text=True).stdout.strip()
    if not keygen:
        pytest.skip("no ssh-keygen on this machine")
    client = SshClient(tmp_path, "/usr/bin/ssh", keygen)
    machine = LoopbackMachine(tmp_path, "box", client.public_key)
    machine.port, machine.host_public = 2222, "ssh-ed25519 AAAAhost"
    client.add(machine)
    config = client.config.read_text()
    assert "Host box\n  HostName 127.0.0.1\n  Port 2222\n" in config
    assert "IdentitiesOnly yes" in config and "IdentityAgent none" in config
    assert "GlobalKnownHostsFile /dev/null" in config and "StrictHostKeyChecking yes" in config
    assert client.known_hosts.read_text() == "box ssh-ed25519 AAAAhost\n"
    wrapper = (client.bin / "ssh").read_text()
    assert "/usr/bin/ssh -F " in wrapper and str(client.config) in wrapper, wrapper


def test_new_key_makes_a_pair_no_client_key_matches(tmp_path, monkeypatch):
    """`ssh-keygen` alone makes it: a machine with OpenSSH's client only has no sshd."""
    keygen = find_program("ssh-keygen")
    if keygen is None:
        pytest.skip("no ssh-keygen on this machine")
    client = SshClient(tmp_path / "client", "/usr/bin/ssh", keygen)
    monkeypatch.setattr(
        loopback_ssh, "find_program", lambda name, extra=(): keygen if name == "ssh-keygen" else None
    )
    public = new_key(tmp_path / "other", "another machine")
    assert public == (tmp_path / "other.pub").read_text().strip()
    assert public.split()[0] == "ssh-ed25519" and public.endswith(" another machine")
    assert (tmp_path / "other").read_text().startswith("-----BEGIN OPENSSH PRIVATE KEY-----")
    assert public.split()[1] != client.public_key.split()[1]


def test_stop_master_runs_ssh_o_stop_through_the_stand_in_with_the_clients_home(tmp_path):
    keygen = subprocess.run(["sh", "-c", "command -v ssh-keygen"], capture_output=True, text=True).stdout.strip()
    if not keygen:
        pytest.skip("no ssh-keygen on this machine")
    system_ssh = tmp_path / "system-ssh"
    system_ssh.write_text('#!/bin/sh\nprintf \'%s\\n\' "$HOME" "$@"\nexit 3\n')
    system_ssh.chmod(0o755)
    client = SshClient(tmp_path, str(system_ssh), keygen)

    stopped = client.stop_master("box", "/tmp/pool/box.sock")

    assert stopped.returncode == 3
    assert stopped.stdout.splitlines() == [
        str(client.directory), "-F", str(client.config), "-O", "stop", "-o", "ControlPath=/tmp/pool/box.sock", "box",
    ]
    assert client.invocations() == [["-O", "stop", "-o", "ControlPath=/tmp/pool/box.sock", "box"]]


def _machine(tmp_path, sessions, daemons):
    state = {
        "running": True,
        "restore": "live",
        "home": "/Users/me",
        "zmx": "/Applications/agterm.app/zmx",
        "socketDirectory": "/tmp/zmx",
        "window": {"id": "W", "name": "Main"},
        "workspace": {"id": "S", "name": "work"},
        "sessions": sessions,
        "daemons": daemons,
    }
    fake_agterm.save_state(tmp_path, state)
    return tmp_path


def _run(directory, *argv, input=None):
    return clock.run(
        [sys.executable, "-I", fake_agterm.__file__, str(directory), *argv],
        30,
        input=input,
        capture_output=True,
        text=True,
    )


def _session(name, daemon):
    return {"id": str(uuid.uuid4()).upper(), "name": name, "cwd": "/r", "panes": [{"pane": "left", "daemon": daemon}]}


def test_the_listing_offers_only_sessions_whose_daemons_run(tmp_path):
    live, gone = f"agterm-{uuid.uuid4().hex}", f"agterm-{uuid.uuid4().hex}"
    kept, dropped = _session("kept", live), _session("dropped", gone)
    directory = _machine(tmp_path, [kept, dropped], [live])
    answer = json.loads(_run(directory, "agtermctl", "zmx", "tree", "--json").stdout)
    remote = answer["result"]["remote"]
    assert answer["ok"] is True and remote["presentation"] == 1
    assert remote["endpoint"] == {"executable": "/Applications/agterm.app/zmx", "socketDirectory": "/tmp/zmx"}
    assert [s["id"] for s in remote["sessions"]] == [kept["id"]]
    assert json.loads((directory / "listing.json").read_text()) == answer


def test_a_companion_row_has_no_companions_and_its_parent_names_every_member_listed_or_not(tmp_path):
    live, gone = f"agterm-{uuid.uuid4().hex}", f"agterm-{uuid.uuid4().hex}"
    parent = _session("parent", live)
    listed = {**_session("listed", live), "parent": parent["id"]}
    unlisted = {**_session("down", gone), "parent": parent["id"]}
    directory = _machine(tmp_path, [parent, listed, unlisted], [live])
    rows = json.loads(_run(directory, "agtermctl", "zmx", "tree", "--json").stdout)["result"]["remote"]["sessions"]
    assert [row["id"] for row in rows] == [parent["id"], listed["id"]]
    assert rows[0]["companions"] == [{"id": listed["id"], "name": "listed"}, {"id": unlisted["id"], "name": "down"}]
    assert "companions" not in rows[1], rows[1]


def test_a_pushed_ended_is_the_streams_last_frame(tmp_path):
    daemon = f"agterm-{uuid.uuid4().hex}"
    session = _session("s", daemon)
    directory = _machine(tmp_path, [session], [daemon])
    stream = subprocess.Popen(
        [sys.executable, "-I", fake_agterm.__file__, str(directory), "agtermctl", "zmx", "present", session["id"]],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        offer = {"version": 1, "kinds": ["ended"], "mode": "viewer"}
        stream.stdin.write(json.dumps({"kind": "hello", "gen": 1, "rev": 1, "hello": offer}) + "\n")
        stream.stdin.flush()
        assert [json.loads(stream.stdout.readline())["kind"] for _ in range(2)] == ["hello", "snapshot"]
        with open(directory / "present" / f"{session['id']}.push.jsonl", "a") as push:
            push.write(json.dumps({"kind": "ended"}) + "\n")
            push.write(json.dumps({"kind": "ping"}) + "\n")

        assert clock.wait_process(stream, 10) == 0
        rest = [json.loads(line)["kind"] for line in stream.stdout]
        assert rest[-1:] == ["ended"] and set(rest) <= {"ended", "ping"}, rest
    finally:
        stream.kill()
        clock.wait_process(stream, 10)


def test_after_ended_the_stream_sends_no_answer_to_a_viewer():
    out = io.StringIO()
    stream = fake_agterm.PresentationOut(1, out)
    stream.send("ack")
    stream.send("ended")
    stream.send("ack")
    assert [json.loads(line)["kind"] for line in out.getvalue().splitlines()] == ["ack", "ended"]
    assert stream.done.is_set()


def test_the_stream_answers_hello_with_the_shared_kinds_and_the_snapshot_then_grants_the_presenter(tmp_path):
    daemon = f"agterm-{uuid.uuid4().hex}"
    session = _session("s", daemon)
    directory = _machine(tmp_path, [session], [daemon])
    offer = {"version": 3, "kinds": ["status", "x"], "mode": "presenter"}
    hello = {"kind": "hello", "gen": 1, "rev": 1, "hello": offer}
    frames = [hello, {"kind": "presenter.acquire", "gen": 1, "rev": 2}, {"kind": "ping", "gen": 1, "rev": 3}]
    stdin = "".join(json.dumps(frame) + "\n" for frame in frames)
    result = _run(directory, "agtermctl", "zmx", "present", session["id"], input=stdin)
    sent = [json.loads(line) for line in result.stdout.splitlines()]
    assert [frame["kind"] for frame in sent] == ["hello", "snapshot", "presenter.granted", "ack"]
    assert sent[0]["hello"] == {"version": 1, "kinds": ["status"], "mode": "presenter"}
    identity = str(uuid.UUID(daemon.removeprefix("agterm-"))).upper()
    assert sent[1]["snapshot"]["layout"] == {"panes": [identity], "primary": identity, "shown": False}
    assert [frame["rev"] for frame in sent] == [1, 2, 3, 4]


def _with_release(directory, release):
    state = json.loads((directory / "state.json").read_text())
    state["release"] = release
    fake_agterm.save_state(directory, state)


@pytest.mark.parametrize(("release", "taken"), [(None, True), ("0.44.1", True), ("0.44.0", False)])
def test_session_new_takes_attach_pending_from_v0_44_1_and_an_older_cli_refuses_it(tmp_path, release, taken):
    directory = _machine(tmp_path, [], [])
    if release is not None:
        _with_release(directory, release)
    result = _run(directory, "agtermctl", "session", "new", "--no-select", "--attach-pending", "--json")
    if taken:
        assert result.returncode == 0 and json.loads(result.stdout)["ok"] is True, result
    else:
        assert (result.returncode, result.stdout) == (64, ""), result
        assert result.stderr == "Error: Unknown option '--attach-pending'\n"


@pytest.mark.parametrize(("release", "serves"), [(None, True), ("0.43.0", True), ("0.42.3", False)])
def test_a_mac_app_serves_its_window_as_a_remote_window_from_v0_43_0(tmp_path, release, serves):
    directory = _machine(tmp_path, [], [])
    if release is not None:
        _with_release(directory, release)
    version = json.loads(_run(directory, "agtermctl", "version", "--json").stdout)["result"]
    assert version["app"]["version"] == (release or fake_agterm.APP["version"])
    assert ("macCatalog" in version) == serves, version
    if serves:
        catalog = {"server": release or fake_agterm.APP["version"], "protocol": 1, "catalog": 1, "live": True}
        if release is None:
            catalog.update(statusSince=True, windows=True)
        assert version["macCatalog"] == catalog
        windows = json.loads(_run(directory, "agtermctl", "window", "list", "--json").stdout)["result"]["windows"]
        assert windows == [{"id": "W", "name": "Main", "open": True, "active": True}]
    subscribe = _run(directory, "agtermctl", "catalog", "subscribe", input="")
    assert (subscribe.returncode == 0) == serves, subscribe


@pytest.mark.parametrize(("release", "since"), [("0.47.2", True), ("0.46.0", True), ("0.45.0", False)])
def test_an_agterm_server_says_from_v0_46_0_that_it_serves_status_since_and_never_windows(tmp_path, release, since):
    directory = _machine(tmp_path, [], [])
    state = json.loads((directory / "state.json").read_text())
    fake_agterm.save_state(directory, {**state, "headless": True, "release": release})
    version = json.loads(_run(directory, "agtermctl", "version", "--json").stdout)["result"]
    versions = {"server": release, "protocol": 1, "catalog": 1, **({"statusSince": True} if since else {})}
    assert (version["headless"], version["versions"]) == (True, versions)
    assert "macCatalog" not in version, version


@pytest.mark.parametrize(("release", "companions"), [(None, True), ("0.44.0", True), ("0.43.0", False)])
def test_the_stream_negotiates_companions_from_v0_44_0(tmp_path, release, companions):
    daemon = f"agterm-{uuid.uuid4().hex}"
    session = _session("s", daemon)
    directory = _machine(tmp_path, [session], [daemon])
    if release is not None:
        _with_release(directory, release)
    offer = {"version": 1, "kinds": ["status", "companions"], "mode": "presenter"}
    hello = json.dumps({"kind": "hello", "gen": 1, "rev": 1, "hello": offer}) + "\n"
    result = _run(directory, "agtermctl", "zmx", "present", session["id"], input=hello)
    kinds = json.loads(result.stdout.splitlines()[0])["hello"]["kinds"]
    assert kinds == (["status", "companions"] if companions else ["status"]), kinds


def _exchange(directory, session, kinds, *frames):
    """What a stream whose viewer lists `kinds` answers to its hello and then to `frames`."""
    hello = {"kind": "hello", "hello": {"version": 1, "kinds": kinds, "mode": "presenter"}}
    lines = "".join(json.dumps({"gen": 1, "rev": rev, **frame}) + "\n" for rev, frame in enumerate([hello, *frames], 1))
    result = _run(directory, "agtermctl", "zmx", "present", session["id"], input=lines)
    return [json.loads(line) for line in result.stdout.splitlines()]


@pytest.mark.parametrize(
    ("release", "spoken"), [(None, 8), ("0.46.1", 7), ("0.45.0", 3), ("0.43.0", 2), ("0.42.3", 1)]
)
def test_the_stream_speaks_the_kinds_of_its_release(tmp_path, release, spoken):
    daemon = f"agterm-{uuid.uuid4().hex}"
    session = _session("s", daemon)
    directory = _machine(tmp_path, [session], [daemon])
    if release is not None:
        _with_release(directory, release)
    # in the order that agterm added them
    asked = ["status", "lead.report", "link.snapshot", "page.pdf", "page.accept", "progress", "view.report", "name"]
    hello, snapshot = _exchange(directory, session, asked)
    assert set(hello["hello"]["kinds"]) == set(asked[:spoken])
    assert ("name" in snapshot["snapshot"]) == (release is None), snapshot


def test_a_viewers_rename_is_applied_sent_as_the_name_and_answered(tmp_path):
    daemon = f"agterm-{uuid.uuid4().hex}"
    session = _session("s", daemon)
    directory = _machine(tmp_path, [session], [daemon])
    acquire = {"kind": "presenter.acquire"}
    rename = {"kind": "rename", "rename": {"id": 4, "name": " Fix Linux "}}
    _, snapshot, granted, *answers = _exchange(directory, session, ["name"], acquire, rename, rename)
    assert (snapshot["snapshot"]["name"], granted["kind"]) == ("", "presenter.granted")
    assert [(a["kind"], a.get("name"), a.get("rename")) for a in answers] == [
        ("name", "Fix Linux", None),
        ("rename.result", None, {"id": 4, "name": "Fix Linux"}),
        ("rename.result", None, {"id": 4, "name": "Fix Linux"}),
    ]
    _, snapshot = _exchange(directory, session, ["name"])
    assert snapshot["snapshot"]["name"] == "Fix Linux"
    # a viewer that did not ask for the names cannot rename
    unasked = _exchange(directory, session, ["status"], acquire, rename)
    assert [frame["kind"] for frame in unasked] == ["hello", "snapshot", "presenter.granted"]
    clear = {"kind": "rename", "rename": {"id": 5, "name": " "}}
    *_, name, result = _exchange(directory, session, ["name"], acquire, clear)
    assert (name["name"], result["rename"]) == ("", {"id": 5, "name": ""})
    assert _listed_names(directory) == ["s"], "the automatic name shows again"


def test_a_rename_needs_the_presenter_role_or_a_pane_the_viewer_leads(tmp_path):
    daemon = f"agterm-{uuid.uuid4().hex}"
    session = _session("s", daemon)
    directory = _machine(tmp_path, [session], [daemon])
    state = json.loads((directory / "state.json").read_text())
    fake_agterm.save_state(directory, {**state, "presenterHeld": True})
    acquire = {"kind": "presenter.acquire"}
    rename = {"kind": "rename", "rename": {"id": 4, "name": "Fix Linux"}}
    pane = str(uuid.UUID(daemon.removeprefix("agterm-"))).upper()
    leads, leads_none = ({"kind": "lead.report", "lead": {"leaders": panes}} for panes in ([pane], []))
    refused = {"id": 4, "error": "another Mac presents this session"}
    kinds = ["name", "lead.report"]
    for before in ([], [acquire], [leads, leads_none]):
        *_, answer = _exchange(directory, session, kinds, *before, rename)
        assert (answer["kind"], answer["rename"]) == ("rename.result", refused), before
    assert _listed_names(directory) == ["s"]
    *_, answer = _exchange(directory, session, kinds, leads, rename)
    assert answer["rename"] == {"id": 4, "name": "Fix Linux"}
    assert _listed_names(directory) == ["Fix Linux"]


def _listed_names(directory):
    answer = json.loads(_run(directory, "agtermctl", "zmx", "tree", "--json").stdout)
    return [row["name"] for row in answer["result"]["remote"]["sessions"]]


def _subscribed(directory, **hello):
    """What a catalog stream answers to a viewer's hello."""
    line = json.dumps({"kind": "hello", "hello": {"version": 1, **hello}}) + "\n"
    result = _run(directory, "agtermctl", "catalog", "subscribe", input=line)
    return [json.loads(line) for line in result.stdout.splitlines()]


def test_a_catalog_stream_gives_the_sessions_of_the_window_it_names(tmp_path):
    daemons = [f"agterm-{uuid.uuid4().hex}" for _ in range(2)]
    sessions = [{**_session(name, daemon), "windowID": name} for name, daemon in zip(("W", "V"), daemons)]
    directory = _machine(tmp_path, sessions, daemons)
    state = json.loads((directory / "state.json").read_text())
    state.update(epoch="E", catalogID="C", otherWindows=[{"id": "V", "name": "notes"}])
    fake_agterm.save_state(directory, state)
    windows = json.loads(_run(directory, "agtermctl", "window", "list", "--json").stdout)["result"]["windows"]
    assert [(window["id"], window["active"]) for window in windows] == [("W", True), ("V", False)]
    for named in ("V", "v"):
        snapshot = _subscribed(directory, window=named)[1]["snapshot"]
        assert (snapshot["catalogID"], [s["name"] for s in snapshot["workspaces"][0]["sessions"]]) == ("V", ["V"])


def test_the_catalog_gives_a_manual_name_only_to_a_session_that_a_person_named(tmp_path):
    daemon = f"agterm-{uuid.uuid4().hex}"
    session = {**_session("s", daemon), "windowID": "W"}
    directory = _machine(tmp_path, [session], [daemon])
    state = json.loads((directory / "state.json").read_text())
    fake_agterm.save_state(directory, {**state, "epoch": "E", "catalogID": "C", "headless": True})

    def names():
        (row,) = _subscribed(directory)[1]["snapshot"]["workspaces"][0]["sessions"]
        return row["name"], row["customName"]

    assert names() == ("s", "")
    rename = ["session", "rename", "--target", session["id"], "--op-id", "O", "--epoch", "E", "--"]
    for given, shown in (("Fix Linux", ("Fix Linux", "Fix Linux")), (" ", ("s", ""))):
        assert _run(directory, "agtermctl", *rename, given).returncode == 0
        assert names() == shown
        delta = json.loads((directory / "catalog.push.jsonl").read_text().splitlines()[-1])["session"]
        assert (delta["name"], delta["customName"]) == shown


def test_the_catalog_gives_the_pages_only_to_a_viewer_that_asks_for_them(tmp_path):
    directory, parent, page, file = _paged(tmp_path)
    state = json.loads((directory / "state.json").read_text())
    top = {**page, "id": str(uuid.uuid4()).upper()}
    del top["parent"]
    state["sessions"][0].update(windowID="W", parent=top["id"])
    pages = [{**p, "windowID": window} for p, window in ((page, "W"), (top, "W"), (top, "V"))]
    state.update(epoch="E", catalogID="C", pages=pages)
    fake_agterm.save_state(directory, state)

    def rows(**hello):
        return _subscribed(directory, window="W", **hello)[1]["snapshot"]["workspaces"][0]["sessions"]

    session, companion, root = rows(pageRows=True)
    assert [row.get("parent") for row in (session, companion, root)] == [top["id"], parent["id"], None]
    assert (companion["id"], companion["primary"], companion["panes"]) == (page["id"], page["id"], [])
    assert companion["page"] == {"kind": "file", "identity": file.name, "endpoint": session["panes"][0]["endpoint"]}
    # a companion of a page that the viewer is not sent shows top-level
    (alone,) = rows()
    assert (alone["id"], "parent" in alone) == (parent["id"], False)


def test_a_mac_app_refuses_a_catalog_of_no_window_it_has_and_an_agterm_server_serves_its_one(tmp_path):
    directory = _machine(tmp_path, [], [])
    state = {**json.loads((directory / "state.json").read_text()), "epoch": "E", "catalogID": "C"}
    fake_agterm.save_state(directory, state)
    host = directory.name
    unnamed, unknown = f"the request names no window on {host}", f"{host} has no window X"
    assert _subscribed(directory) == [{"kind": "refused", "reason": unnamed, "final": True}]
    assert _subscribed(directory, window="X") == [{"kind": "refused", "reason": unknown, "final": True}]
    fake_agterm.save_state(directory, {**state, "restore": "off"})
    (refused,) = _subscribed(directory, window="W")
    assert refused["reason"] == f"{host} does not run Live sessions, which a remote window needs"
    fake_agterm.save_state(directory, {**state, "headless": True})
    assert _subscribed(directory)[1]["snapshot"]["catalogID"] == "C"


def test_a_refused_stream_exits_with_its_reason_on_stderr(tmp_path):
    directory = _machine(tmp_path, [], [])
    result = _run(directory, "agtermctl", "zmx", "present", "NOPE")
    assert (result.returncode, result.stdout, result.stderr) == (1, "", "Error: no such session: NOPE\n")


class _Attach:
    """One `zmx attach` of `daemon` on a pty of its own, as a viewer's ssh runs it."""

    def __init__(self, directory, daemon, nonce, claim=False, reclaim=None):
        import pty  # POSIX only: collecting this module on Windows must reach its skip mark

        self.master, slave = pty.openpty()
        env = {"PATH": "/usr/bin:/bin", "ZMX_MANAGED": nonce, **({"ZMX_MANAGED_CLAIM": "1"} if claim else {})}
        if reclaim is not None:
            env["ZMX_MANAGED_RECLAIM"] = reclaim
        self.process = subprocess.Popen(
            [sys.executable, "-I", fake_agterm.__file__, str(directory), "zmx", "attach", daemon, "/bin/sh"],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env,
            start_new_session=True,
        )
        os.close(slave)
        self.output = ""

    def read(self, needle=None, seconds=20.0):
        """What it printed so far: read until it holds `needle`, or for `seconds` when none is given."""
        deadline = clock.monotonic() + seconds
        while clock.monotonic() < deadline and (needle is None or needle not in self.output):
            ready, _, _ = select.select([self.master], [], [], 0.05)
            if ready:
                try:
                    self.output += os.read(self.master, 4096).decode(errors="replace")
                except OSError:
                    break
        assert needle is None or needle in self.output, f"no {needle!r} in {self.output!r}"
        return self.output

    def type(self, text):
        os.write(self.master, text.encode())

    def close(self):
        self.process.kill()
        clock.wait_process(self.process, 10)
        os.close(self.master)


@pytest.fixture
def attach(tmp_path):
    daemon = f"agterm-{uuid.uuid4().hex}"
    directory = _machine(tmp_path, [_session("build", daemon)], [daemon])
    opened = []

    def start(nonce, claim=False, reclaim=None):
        opened.append(_Attach(directory, daemon, nonce, claim, reclaim))
        return opened[-1]

    start.directory, start.daemon = directory, daemon
    yield start
    for one in opened:
        if one.process.poll() is None:
            one.close()


def test_a_managed_attach_follows_the_apps_window_and_what_it_types_is_dropped(attach):
    viewer = attach("n1")
    viewer.read("agterm$ ")
    assert viewer.output.startswith("\x1b]2;zmx-role;n1:follower:1\x1b\\"), viewer.output

    viewer.type("echo typed-$((6*7))\r")

    typed = viewer.read(seconds=1.0)
    assert "typed" not in typed, f"a follower's input reached the pane or was echoed: {typed!r}"


def test_a_claiming_attach_leads_and_its_typed_line_runs(attach):
    viewer = attach("n2", claim=True)
    viewer.read("agterm$ ")
    assert viewer.output.startswith("\x1b]2;zmx-role;n2:leader:2\x1b\\"), viewer.output

    viewer.type("echo typed-$((6*7))\r")

    viewer.read("typed-42")


def test_the_window_fills_the_lead_a_leaving_attach_left_and_the_next_attach_follows(attach):
    leader = attach("n1", claim=True)
    leader.read("zmx-role;n1:leader:2")
    follower = attach("n2")
    follower.read("zmx-role;n2:follower:2")

    leader.close()

    follower.read("zmx-role;n2:follower:3")
    attach("n3").read("zmx-role;n3:follower:3")


def test_a_reconnect_takes_back_the_lead_the_window_only_filled(attach):
    first = attach("v1", claim=True)
    first.read("zmx-role;v1:leader:2")
    first.close()
    attach("o2").read("zmx-role;o2:follower:3")

    attach("v2", reclaim="v1").read("zmx-role;v2:leader:4")


def test_a_reconnect_follows_once_the_window_was_used(attach):
    first = attach("v1", claim=True)
    first.read("zmx-role;v1:leader:2")
    first.close()
    attach("o2").read("zmx-role;o2:follower:3")

    fake_agterm.use_window(attach.directory, attach.daemon)

    attach("v2", reclaim="v1").read("zmx-role;v2:follower:3")
    attach("v3", reclaim="v9").read("zmx-role;v3:follower:3")


def test_a_reconnect_takes_back_the_lead_the_window_held_from_the_start_until_it_is_used(attach):
    attach("v2", reclaim="v1").read("zmx-role;v2:leader:2")


def test_a_reconnect_follows_the_window_used_since_it_created_the_daemon(attach):
    fake_agterm.use_window(attach.directory, attach.daemon)

    attach("v2", reclaim="v1").read("zmx-role;v2:follower:1")


def test_a_follower_ends_when_its_daemon_exits(attach):
    follower = attach("n1")
    follower.read("agterm$ ")
    state = json.loads((attach.directory / "state.json").read_text())
    state["daemons"] = []
    fake_agterm.save_state(attach.directory, state)

    assert clock.wait_process(follower.process, 20) == 0


def test_a_reconnect_takes_back_a_lead_its_own_dropped_attach_still_holds(attach):
    attach("v1", claim=True).read("zmx-role;v1:leader:2")
    attach("v3", reclaim="v9").read("zmx-role;v3:follower:2")
    attach("v2", reclaim="v1").read("zmx-role;v2:leader:3")



# what a Windows Python lacks; `None` in `sys.modules` makes the import fail as it does there
POSIX_ONLY_MODULES = ("fcntl", "termios", "tty", "pty", "pwd", "grp", "resource")


def test_the_stand_in_and_its_machine_import_where_the_posix_only_modules_are_missing():
    """The Windows run collects the agterm peer tests, whose modules import these, before their marks skip them."""
    script = (
        "import sys\n"
        f"sys.path[:0] = {sys.path!r}\n"
        f"sys.modules.update(dict.fromkeys({POSIX_ONLY_MODULES!r}))\n"
        "import agterm_conformance.agterm_mac, agterm_conformance.fake_agterm\n"
    )
    result = subprocess.run([sys.executable, "-c", script], capture_output=True, text=True)
    assert result.returncode == 0, result.stderr


def test_session_close_with_terminate_ends_the_session_and_its_daemons(tmp_path):
    daemon = f"agterm-{uuid.uuid4().hex}"
    session = _session("doomed", daemon)
    directory = _machine(tmp_path, [session], [daemon])
    result = _run(directory, "agtermctl", "session", "close", "--terminate", "--target", session["id"], "--json")
    assert json.loads(result.stdout) == {"ok": True, "result": {"id": session["id"]}}, result
    state = json.loads((directory / "state.json").read_text())
    assert (state["sessions"], state["daemons"]) == ([], [])


def test_session_close_with_terminate_hangs_up_the_attach_that_leads_its_daemon(attach):
    leader = attach("n1", claim=True)
    leader.read("zmx-role;n1:leader:2")
    session = json.loads((attach.directory / "state.json").read_text())["sessions"][0]

    _run(attach.directory, "agtermctl", "session", "close", "--terminate", "--target", session["id"], "--json")

    assert clock.wait_process(leader.process, 20) != 0


def test_a_daemon_that_ends_is_off_the_saved_state_before_its_leader_is_hung_up(tmp_path, monkeypatch):
    daemon = f"agterm-{uuid.uuid4().hex}"
    directory = _machine(tmp_path, [_session("s", daemon)], [daemon])
    leader = subprocess.Popen(["cat"], stdin=subprocess.PIPE)
    try:
        fake_agterm._change_lead(directory, daemon, lambda lead: {**lead, "leader": leader.pid, "idle": False})
        seen = []
        kill = os.kill

        def signal_sent(pid, number):
            if number == signal.SIGHUP:
                seen.append(("hang up", pid))
            kill(pid, number)

        def save(state):
            seen.append(("save", daemon in state["daemons"]))
            fake_agterm.save_state(directory, state)

        monkeypatch.setattr(fake_agterm.os, "kill", signal_sent)
        fake_agterm.end_daemons(directory, json.loads((directory / "state.json").read_text()), {daemon}, save)
        assert seen == [("save", False), ("hang up", leader.pid)]
        assert clock.wait_process(leader, 10) == -signal.SIGHUP
    finally:
        leader.kill()
        leader.stdin.close()
        clock.wait_process(leader, 10)


def _paged(tmp_path):
    """A machine with a session and a page companion of it showing an HTML file, and that file's neighbour."""
    folder = tmp_path / "pages"
    folder.mkdir()
    file = folder / "board.html"
    file.write_text("<title>board</title>" + "x" * (fake_agterm.MAX_CHUNK_BYTES + 10))
    (tmp_path / "secret.txt").write_text("not the page's")
    daemon = f"agterm-{uuid.uuid4().hex}"
    parent = _session("parent", daemon)
    page = {"id": str(uuid.uuid4()).upper(), "name": "board", "cwd": "/r", "parent": parent["id"],
            "file": str(file), "overlay": str(uuid.uuid4()).upper()}
    machine = tmp_path / "mac"
    machine.mkdir()
    directory = _machine(machine, [parent], [daemon])
    fake_agterm.save_state(directory, {**json.loads((directory / "state.json").read_text()), "pages": [page]})
    return directory, parent, page, file


def test_the_listing_leaves_out_what_a_page_is_handed_over_with(tmp_path):
    directory, _, page, _ = _paged(tmp_path)
    rows = json.loads(_run(directory, "agtermctl", "zmx", "tree", "--json").stdout)["result"]["remote"]["sessions"]
    row = next(row for row in rows if row["id"] == page["id"])
    assert "file" not in row and "overlay" not in row, row
    assert (row["content"], row["panes"]) == ("page", []), row


def test_a_page_has_a_stream_with_no_layout_that_presents_and_renames_it(tmp_path):
    """What agterm-server v0.47.2 answers for a page's id: `zmx present` takes it as it takes a session's."""
    directory, _, page, _ = _paged(tmp_path)
    rename = {"kind": "rename", "rename": {"id": 1, "name": "plan"}}
    hello, snapshot, *answers = _exchange(
        directory, page, ["name", "layout"], {"kind": "ping"}, {"kind": "presenter.acquire"}, rename
    )
    assert (hello["kind"], snapshot["snapshot"]) == ("hello", {"name": ""})
    assert [frame["kind"] for frame in answers] == ["ack", "presenter.granted", "name", "rename.result"]
    assert answers[-1]["rename"] == {"id": 1, "name": "plan"}
    assert "plan" in _listed_names(directory)


def test_page_attach_hands_over_the_page_with_a_token_one_page_serve_claims(tmp_path):
    directory, parent, page, file = _paged(tmp_path)
    assert json.loads(_run(directory, "agtermctl", "session", "overlay", "page-attach", "--target", parent["id"],
                           "--json").stdout) == {"ok": False, "error": "not a page session"}
    answer = json.loads(
        _run(directory, "agtermctl", "session", "overlay", "page-attach", "--target", page["id"], "--json").stdout
    )
    assert (answer["ok"], answer["result"]["id"], answer["result"]["parent"]) == (True, page["id"], parent["id"])
    handed = answer["result"]["companionPage"]
    assert (handed["page"], handed["source"], handed["identity"]) == (
        page["overlay"], {"file": {"path": str(file)}}, "board.html"
    )
    requests = [
        {"kind": "resource", "id": 1, "path": str(file)},
        {"kind": "resource", "id": 2, "path": str(file.parent / ".." / "secret.txt")},
    ]
    served = _run(directory, "agtermctl", "session", "overlay", "page-serve", handed["token"],
                  input="".join(json.dumps(request) + "\n" for request in requests))
    assert served.returncode == 0, served.stderr
    frames = [json.loads(line) for line in served.stdout.splitlines()]
    assert [(f["kind"], f["id"]) for f in frames] == [
        ("head", 1), ("chunk", 1), ("chunk", 1), ("end", 1), ("failure", 2)
    ], frames
    assert frames[0]["mimeType"] == "text/html"
    body = b"".join(base64.b64decode(f["data"]) for f in frames if f["kind"] == "chunk")
    assert body == file.read_bytes()
    assert frames[-1]["error"] == "file is outside the page's folder"
    again = _run(directory, "agtermctl", "session", "overlay", "page-serve", handed["token"], input="")
    assert (again.returncode, again.stdout, again.stderr) == (1, "", "error: page not claimable\n")


def test_page_attach_takes_accept_files_from_v0_46_0_and_an_accepting_page_needs_it(tmp_path):
    directory, _, page, _ = _paged(tmp_path)
    state = json.loads((directory / "state.json").read_text())
    state["pages"][0]["acceptFiles"] = True
    fake_agterm.save_state(directory, state)
    attach = ("agtermctl", "session", "overlay", "page-attach", "--target", page["id"], "--json")
    assert json.loads(_run(directory, *attach).stdout) == {
        "ok": False, "error": "this page takes dropped files, which needs a newer agterm on the Mac showing it"
    }
    handed = json.loads(_run(directory, *attach, "--accept-files").stdout)["result"]["companionPage"]
    assert handed["acceptFiles"] is True
    _with_release(directory, "0.45.0")
    refused = _run(directory, *attach, "--accept-files")
    assert (refused.returncode, refused.stdout, refused.stderr) == (64, "", "Error: Unknown option '--accept-files'\n")
