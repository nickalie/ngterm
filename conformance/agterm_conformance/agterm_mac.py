"""A Mac running upstream agterm, as a viewer reaches it over ssh: a `loopback_ssh.LoopbackMachine` whose HOME's
`.local/bin` holds the stand-in `agtermctl` and whose app bundle holds its `zmx` (`fake_agterm`). The test sets what the
app shows (`add_session`, `add_page`), reads what the viewer ran there (`calls`) and drives the presentation stream
(`push`, `received`). A machine may also have ngterm installed beside it (`install_ngtermctl`), answering for another
instance of the build under test, or run agterm-server instead of the Mac app (`AgtermWorld.agterm_server`), which
serves a remote window's catalog stream (`catalog_received`). The app answers as agterm v0.47.2, or as an older release
a test names (`release`). A machine reached through a proxy (`AgtermWorld.agterm_mac(severable=True)`) can lose every
ssh link at once (`sever`), as on a lost network."""

from __future__ import annotations

import json
import os
import shlex
import sys
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
from agterm_conformance import fake_agterm
from agterm_conformance.loopback_ssh import LoopbackMachine, SshClient, require_openssh
from agterm_conformance.remote_origin import SeveringProxy
from agterm_conformance.wait import wait_until

LISTING_HEADER = "ngterm-peer: agterm"


class AgtermMac:
    def __init__(self, machine: LoopbackMachine, headless: bool = False, proxy: SeveringProxy | None = None) -> None:
        self.machine = machine
        self.proxy = proxy
        self.directory = machine.directory
        self.app = self.directory / "agterm.app"
        self.app.mkdir()
        self.zmx = self.app / "zmx"
        script = os.fspath(Path(fake_agterm.__file__).resolve())
        self._wrap(self.zmx, script, "zmx")
        self._wrap(machine.bin / "agtermctl", script, "agtermctl", fast_listing=True)
        socket_directory = self.directory / "zmx-sockets"
        socket_directory.mkdir()
        self._save(
            {
                "running": True,
                "restore": "live",
                "home": os.fspath(machine.home),
                "zmx": os.fspath(self.zmx),
                "socketDirectory": os.fspath(socket_directory),
                "window": {"id": str(uuid.uuid4()).upper(), "name": "Main"},
                "workspace": {"id": str(uuid.uuid4()).upper(), "name": "work"},
                "sessions": [],
                "daemons": [],
                "pages": [],
                "headless": headless,
                "epoch": uuid.uuid4().hex,
                "catalogID": str(uuid.uuid4()).upper(),
            }
        )

    def _wrap(self, path: Path, script: str, program: str, fast_listing: bool = False) -> None:
        # the listing is printed from the file the state keeps, so a loaded host answers it within the viewer's
        # deadline; every other command starts the stand-in
        directory = shlex.quote(os.fspath(self.directory))
        listing = (
            'if [ "$*" = "zmx tree --json" ]; then\n'
            f"  printf '%s\\n' '{{\"program\": \"agtermctl\", \"argv\": [\"zmx\", \"tree\", \"--json\"], "
            f"\"env\": {{}}, \"ngterm\": []}}' >> {directory}/calls.jsonl\n"
            f"  exec cat {directory}/listing.json\n"
            "fi\n"
            if fast_listing
            else ""
        )
        path.write_text(
            "#!/bin/sh\n"
            + listing
            + f"exec {shlex.quote(sys.executable)} -I {shlex.quote(script)} {shlex.quote(os.fspath(self.directory))} "
            f'{program} "$@"\n'
        )
        path.chmod(0o755)

    @property
    def endpoint(self) -> dict[str, str]:
        state = self.state()
        return {"executable": state["zmx"], "socketDirectory": state["socketDirectory"]}

    def state(self) -> dict[str, Any]:
        return json.loads((self.directory / "state.json").read_text())

    def _save(self, state: dict[str, Any]) -> None:
        fake_agterm.save_state(self.directory, state)

    def update(self, change: Callable[[dict[str, Any]], None]) -> None:
        state = self.state()
        change(state)
        self._save(state)

    def add_session(
        self,
        name: str,
        cwd: str = "/Users/me/repo",
        split: bool = False,
        foreground: list[str] | None = None,
        context: str | None = None,
        snapshot: dict[str, Any] | None = None,
        parent: dict[str, Any] | None = None,
        window: dict[str, str] | None = None,
        manual_name: str | None = None,
    ) -> dict[str, Any]:
        """A live session of the app's, every pane's daemon running, a companion of `parent` when given, in its first
        window or in `window`; its listing entry. `name` is its automatic name, which `manual_name` hides."""
        state = self.state()
        window = window or state["window"]
        panes = [{"pane": "left", "daemon": f"agterm-{uuid.uuid4().hex}"}]
        if foreground:
            panes[0]["foreground"] = foreground
        if split:
            panes.append({"pane": "right", "daemon": f"agterm-{uuid.uuid4().hex}"})
        session: dict[str, Any] = {
            "id": str(uuid.uuid4()).upper(),
            "name": name,
            "windowID": window["id"],
            "windowName": window["name"],
            "workspaceID": state["workspace"]["id"],
            "workspaceName": state["workspace"]["name"],
            "cwd": cwd,
            "panes": panes,
        }
        if split:
            session["splitAxis"] = "horizontal"
        if context is not None:
            session["context"] = context
        if snapshot is not None:
            session["snapshot"] = snapshot
        if parent is not None:
            session["parent"] = parent["id"]
        if manual_name is not None:
            fake_agterm.name_session(session, manual_name)
        state["sessions"].append(session)
        state["daemons"].extend(pane["daemon"] for pane in panes)
        self._save(state)
        return session

    def add_window(self, name: str) -> dict[str, str]:
        """One more open window of the app's."""
        window = {"id": str(uuid.uuid4()).upper(), "name": name}
        self.update(lambda state: state.setdefault("otherWindows", []).append(window))
        return window

    def add_page(
        self, name: str, parent: dict[str, Any] | None = None, accept_files: bool = False
    ) -> dict[str, Any]:
        """A page of the app's, a companion of `parent` when given; it owns no daemon. It shows an HTML file of the
        machine's titled `name` (`page_title`), which a viewer that attaches the page loads over `page-serve`, and takes
        dropped files with `accept_files`."""
        state = self.state()
        page_id = str(uuid.uuid4()).upper()
        folder = self.machine.home / "pages" / page_id
        folder.mkdir(parents=True)
        file = folder / f"{name}.html"
        file.write_text(f"<!doctype html><title>{self.page_title(name)}</title><p>{name}</p>\n")
        page: dict[str, Any] = {
            "id": page_id,
            "file": os.fspath(file),
            "overlay": str(uuid.uuid4()).upper(),
            "name": name,
            "windowID": state["window"]["id"],
            "windowName": state["window"]["name"],
            "workspaceID": state["workspace"]["id"],
            "workspaceName": state["workspace"]["name"],
            "cwd": "/Users/me",
        }
        if parent is not None:
            page["parent"] = parent["id"]
        if accept_files:
            page["acceptFiles"] = True
        state["pages"].append(page)
        self._save(state)
        return page

    @staticmethod
    def page_title(name: str) -> str:
        """The title of the HTML file `add_page` gives a page named `name`."""
        return f"agterm page {name}"

    def session(self, session_id: str) -> dict[str, Any] | None:
        return next((s for s in self.state()["sessions"] if s["id"] == session_id), None)

    def end_daemons(self, session: dict[str, Any]) -> None:
        """The session's daemons exit while the app still lists the session, as `fake_agterm.end_daemons` says."""
        gone = {pane["daemon"] for pane in session["panes"]}
        fake_agterm.end_daemons(self.directory, self.state(), gone, self._save)

    def end_session(self, session: dict[str, Any]) -> None:
        """The app ends the session for good: it is no longer listed, and its daemons exit, as
        `fake_agterm.end_daemons` says."""
        gone = {pane["daemon"] for pane in session["panes"]}
        state = self.state()
        state["sessions"] = [s for s in state["sessions"] if s["id"] != session["id"]]
        fake_agterm.end_daemons(self.directory, state, gone, self._save)

    def vanish_on_attach(self, session: dict[str, Any]) -> None:
        """The session's daemons are gone by the time a pane's attach reaches zmx, while the app still lists them."""
        gone = [pane["daemon"] for pane in session["panes"]]
        self.update(lambda state: state.update(vanished=[*state.get("vanished", []), *gone]))

    def remove_all(self) -> None:
        def clear(state: dict[str, Any]) -> None:
            state.update(sessions=[], daemons=[], vanished=[], pages=[])
            state.pop("release", None)
            state.pop("presenterHeld", None)
            state.pop("pageOffers", None)
            state.pop("otherWindows", None)
            state.pop("mute", None)

        self.update(clear)

    def release(self, version: str) -> None:
        """The app answers as agterm `version`, an older release than the stand-in's own."""
        self.update(lambda state: state.update(release=version))

    def hold_presenter(self, held: bool) -> None:
        """Another viewer holds the presenter role of every session, so an acquire is refused, or no longer does."""
        self.update(lambda state: state.update(presenterHeld=held))

    def mute(self) -> None:
        """The app takes a viewer's `rename` and does not answer it."""
        self.update(lambda state: state.update(mute=True))

    def leader(self, daemon: str) -> int | None:
        """The pid of the attach that leads the daemon, while it runs; `None` while the app's window leads."""
        return fake_agterm.leader(self.directory, daemon)

    def use_window(self, daemon: str) -> None:
        """A person at the Mac types into the daemon's pane in its window."""
        fake_agterm.use_window(self.directory, daemon)

    def sever(self) -> None:
        """Cuts every ssh connection open to the machine now; sshd and later connections carry on."""
        assert self.proxy is not None, "the machine was not started severable"
        self.proxy.sever()

    @staticmethod
    def pane_identity(daemon: str) -> str:
        """The origin pane identity a daemon name encodes, as the wire spells a `PresentationPane`."""
        return str(uuid.UUID(daemon.removeprefix("agterm-"))).upper()

    # -- what the viewer ran there

    def calls(self, program: str | None = None) -> list[dict[str, Any]]:
        try:
            lines = (self.directory / "calls.jsonl").read_text().splitlines()
        except FileNotFoundError:
            return []
        entries = [json.loads(line) for line in lines if line.strip()]
        return [entry for entry in entries if program is None or entry["program"] == program]

    def wait_call(self, predicate: Callable[[dict[str, Any]], bool], program: str | None = None, timeout: float = 30):
        def found():
            calls = self.calls(program)
            match = next((call for call in calls if predicate(call)), None)
            assert match is not None, f"no matching {program or 'call'} on {self.machine.alias}: {calls}"
            return match

        return wait_until(found, timeout=timeout)

    # -- the presentation stream

    def received(self, session_id: str) -> list[dict[str, Any]]:
        path = self.directory / "present" / f"{session_id}.received.jsonl"
        try:
            return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
        except FileNotFoundError:
            return []

    def wait_received(self, session_id: str, kind: str, timeout: float = 30) -> dict[str, Any]:
        def found():
            frames = self.received(session_id)
            match = next((frame for frame in frames if frame.get("kind") == kind), None)
            assert match is not None, f"no {kind} frame from the viewer for {session_id}: {frames}"
            return match

        return wait_until(found, timeout=timeout)

    def push(self, session_id: str, kind: str, **payload: Any) -> None:
        """A frame the app sends on the session's open streams (`gen` and `rev` are the stream's)."""
        path = self.directory / "present" / f"{session_id}.push.jsonl"
        path.parent.mkdir(exist_ok=True)
        with open(path, "a", encoding="utf-8") as pending:
            pending.write(json.dumps({"kind": kind, **payload}) + "\n")

    # -- the catalog stream of a remote window

    def catalog_received(self) -> list[dict[str, Any]]:
        path = self.directory / "catalog.received.jsonl"
        try:
            return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
        except FileNotFoundError:
            return []

    # -- ngterm beside it

    def install_ngtermctl(self, ctl: Path, state_dir: Path) -> None:
        """This build's CLI on the machine, answering for the instance whose state directory is `state_dir`."""
        wrapper = self.machine.bin / "ngtermctl"
        wrapper.write_text(
            "#!/bin/sh\n"
            f"NGTERM_STATE_DIR={shlex.quote(os.fspath(state_dir))} exec {shlex.quote(os.fspath(ctl))} \"$@\"\n"
        )
        wrapper.chmod(0o755)


class AgtermWorld:
    """The viewer's ssh client and the machines it reaches over loopback. `stop` ends every machine's sshd."""

    def __init__(self, root: Path) -> None:
        if sys.platform == "win32":
            pytest.skip("the loopback machine is POSIX only: a Windows host runs no unprivileged sshd")
        self._sshd, ssh, self._keygen = require_openssh()
        self.root = root
        self.client = SshClient(root, ssh, self._keygen)
        self.machines: list[LoopbackMachine] = []
        self.proxies: list[SeveringProxy] = []

    def machine(self, alias: str, severable: bool = False) -> tuple[LoopbackMachine, SeveringProxy | None]:
        machine = LoopbackMachine(self.root, alias, self.client.public_key)
        self.machines.append(machine)
        machine.start(self._sshd, self._keygen)
        proxy = None
        if severable:
            proxy = SeveringProxy(machine.port)
            self.proxies.append(proxy)
        self.client.add(machine, port=None if proxy is None else proxy.port)
        self.client.warm(machine)
        return machine, proxy

    def agterm_mac(self, alias: str, severable: bool = False) -> AgtermMac:
        """A Mac running agterm; `severable` reaches it through a proxy whose connections a test cuts."""
        machine, proxy = self.machine(alias, severable)
        return AgtermMac(machine, proxy=proxy)

    def agterm_server(self, alias: str) -> AgtermMac:
        """A machine running agterm-server, not the Mac app: its listing says `headless` and it serves a catalog."""
        return AgtermMac(self.machine(alias)[0], headless=True)

    def stop(self) -> None:
        for proxy in self.proxies:
            proxy.stop()
        for machine in self.machines:
            machine.stop()
