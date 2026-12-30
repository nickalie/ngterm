"""A stand-in for upstream agterm on a Mac, run on a loopback machine (`agterm_mac.AgtermMac`): its `agtermctl` and its
bundled `zmx`, answering what a viewer runs over ssh the way agterm does at the release `APP` names, or at an older
one in `state["release"]`, which lacks what came after it (the `*_SINCE` constants). An outside service the suite may
fake, built from upstream's own sources and fixtures, never from this build's code:

- `agtermctl zmx tree --json`: the ok `ControlResponse` whose `result.remote` is `RemoteTreeMerger.candidates`'
  `ControlRemoteTree` (`RemoteTree.swift`; the fixture shape of `ControlServerRemoteGroupTests.swift`): the live
  sessions, the app's own pages with no panes (a top-level page always, a page companion when its parent is listed)
  and, from an agterm-server (`state["headless"]`), `headless: true`;
- `agtermctl zmx present SESSION`: the presentation stream (`PresentationFrames.swift`, `PresentationHub.swift`) of a
  session, or of a page, whose snapshot has no layout: the viewer's hello first, answered by hello with the kinds both
  speak and the snapshot, then pings, acks, the presenter grant (refused while `state["presenterHeld"]` says another
  viewer presents), the answers to its renames (none while `state["mute"]` says that the app does not answer) and
  whatever the test pushes; stdout carries frames and nothing else, a refused session exits 1 with its reason on stderr
  (`ZmxCommands.swift` `Present`); a status shape the viewer's hello does not accept is cleared
  (`PresentationHub.acceptedShapes`);
- `agtermctl session overlay page-attach --target PAGE`: one attachment of a page (`PageAttachmentBook.offer`): the
  page as a `PresentationPage` of its HTML file and a single-use token, under its parent; `session overlay page-serve
  TOKEN` claims the token once (`PageAttachmentBook.claim`, `OverlayPageServe.swift`) and then serves the page's
  channel (`PageServeFrames.swift`): a `resource` inside the file's folder answers `head`, `chunk` and `end`, anything
  else a `failure`, until the viewer hangs up;
- `agtermctl restore mode`, `session new|duplicate|close [--terminate]` and `session overlay run-job`, each `--json`
  answered as a `ControlResponse`; `session new` takes `--attach-pending` (v0.44.1, #1083), which an agterm `state["release"]` names
  as older refuses as swift-argument-parser does: exit 64, nothing on stdout;
- `agtermctl version --json`: the app's identity, and from an agterm-server `headless` and its `CatalogVersions`, from
  a Mac app since v0.43.0 the `macCatalog` it serves its windows as remote windows with (#1018,
  `ControlServer+MacCatalog.swift`);
- `agtermctl window list --json`: the Mac app's windows;
- on an agterm-server, and on a Mac app since v0.43.0, `agtermctl catalog subscribe`: the catalog stream
  (`CatalogFrames.swift`, `CatalogHub.swift`): the viewer's hello first, answered by hello with the epoch and versions
  and the snapshot of the live sessions, and of the pages for a hello with `pageRows` (a Mac app's, those of the one
  window that the hello names, as no viewer here asks for all of them), then pings, acks and the deltas the app makes;
  `session rename --target ID --op-id OP --epoch E -- NAME` renames the session, sends its `session.changed`
  delta at the next revision and answers with the operation's receipt;
- `zmx attach DAEMON COMMAND...`: attaches a live daemon, else creates it running COMMAND, as zmx does, under the
  explicit leadership of agterm's zmx (`scripts/zmx-patches/0001-explicit-leadership.patch`, `ZmxLead.swift`). The
  app's own window is attached to every daemon it lists and leads it, idle until it is used (`use_window`), so a
  client that opted in (`ZMX_MANAGED`) follows unless it claims (`ZMX_MANAGED_CLAIM`); it is told its role as a
  `zmx-role;<nonce>:<role>:<generation>` title before anything else. The leader gets the pane's shell; a follower's
  terminal is raw and what it sends is dropped, and it ends when its daemon exits. When an attach that led goes
  away, the window attaches again without a claim and fills the vacancy, idle until it is used; a follower is told
  the new generation. An attach taking back a lead it lost with its link (`ZMX_MANAGED_RECLAIM`, the token of the
  attach that led) leads while that attach still leads or the window leads idle (`0008-reclaim-dropped-lead.patch`).
  Short of zmx: each leader runs a shell of its own, a leader that lost the lead to a claim is not told and keeps its
  shell when the daemon exits, and an unmanaged client leads at once (zmx's takes the lead with its first key).

Run as `python -I fake_agterm.py MACHINE_DIR PROGRAM ARGS...`. The machine's `state.json` holds what the app shows;
every invocation is logged to `calls.jsonl`, each stream's received frames to `present/<session>.received.jsonl`, and
frames a test appends to `present/<session>.push.jsonl` are sent on the session's open streams. The listing alone is
printed by the `agtermctl` wrapper from `listing.json` (`save_state`), without starting Python. Each catalog stream's
received frames go to `catalog.received.jsonl`, and the deltas the app makes to `catalog.push.jsonl`, which every open
catalog stream sends on.
"""

from __future__ import annotations

import base64
import contextlib
import json
import os
import select
import signal
import sys
import threading
import time
import uuid
from pathlib import Path

PRESENTATION_VERSION = 1
CATALOG_VERSION = 1
# what the stand-in reports on `version`, the release it answers as
APP = {"version": "0.47.2", "commit": "5ae6af0e"}
# the first release whose `session new` takes `--attach-pending` (#1083)
ATTACH_PENDING_SINCE = (0, 44, 1)
# the first release whose Mac app serves its windows as remote windows (#1018)
MAC_CATALOG_SINCE = (0, 43, 0)
# the first release whose `page-attach` takes `--accept-files` (#1144)
ACCEPT_FILES_SINCE = (0, 46, 0)
# the first release whose `CatalogVersions` say `statusSince`, and from a Mac app `windows`
CATALOG_WINDOWS_SINCE = (0, 46, 0)
# `PresentationHub.supportedKinds`
SUPPORTED_KINDS = [
    "status", "hud", "notify", "message", "mail", "context", "info", "layout", "sound", "ask.form", "ask.other",
    "overlay.points", "page.content", "page.document", "page.pdf", "page.links", "status.shapes",
    "status.checkmark", "link.click", "link.snapshot", "pending.snapshot", "job.token", "page.forward", "page.text",
    "page.files", "page.expand", "page.accept", "status.clear", "restart.respawn", "presenter.vacant", "lead.report",
    "offer.id", "ended", "companions", "progress", "job.progress", "lead.device", "view.report", "question.held",
    "name", "page.request", "page.rejected", "page.close", "page.closed", "page.command", "page.state",
    "pick.request", "pick.resolve", "pick.rejected", "pick.dismiss",
]
# the first release of a kind that v0.42.3 lacks; `companions` hands over the pages opened later (#1044)
KINDS_SINCE = {
    **dict.fromkeys(
        ("message", "mail", "page.files", "page.expand", "status.clear", "restart.respawn", "presenter.vacant",
         "lead.report", "offer.id", "ended"),
        (0, 43, 0),
    ),
    **dict.fromkeys(("link.snapshot", "companions"), (0, 44, 0)),
    **dict.fromkeys(
        ("page.pdf", "page.accept", "progress", "job.progress", "lead.device", "view.report", "question.held"),
        (0, 46, 0),
    ),
    "name": (0, 47, 0),
}
# `StatusShape.original` and `.expanded`; `checkmark` needs `status.checkmark` (`PresentationHub.acceptedShapes`)
ORIGINAL_SHAPES = {"circle", "square", "triangle", "diamond", "capsule", "star"}
EXPANDED_SHAPES = ORIGINAL_SHAPES | {"triangle-down", "play", "seal", "bolt", "bell"}
PING_SECONDS = 5.0
# `PageServeCodec.maxChunkBytes`
MAX_CHUNK_BYTES = 64 * 1024
# `CatalogHub`'s heartbeat
CATALOG_PING_SECONDS = 10.0
PUSH_POLL = 0.05
# the leader of a daemon no client has claimed: the app's own window
WINDOW = "window"
LEAD_POLL = 0.2
LOGGED_VARIABLES = (
    "ZMX_SESSION", "ZMX_SESSION_PREFIX", "ZMX_NO_DETACH_KEY", "ZMX_DIR", "ZMX_MANAGED", "ZMX_MANAGED_CLAIM",
    "ZMX_MANAGED_RECLAIM", "HOME",
)


def _write_json(path: Path, value) -> None:
    temporary = path.with_suffix(f".{os.getpid()}.tmp")
    temporary.write_text(json.dumps(value, indent=1))
    os.replace(temporary, path)


def _encode(value) -> str:
    # `PresentationCodec.encode`: sorted keys, no escaped slashes, one line
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


class Machine:
    def __init__(self, directory: Path) -> None:
        self.directory = directory
        self.state_path = directory / "state.json"
        self.present = directory / "present"

    def state(self):
        return json.loads(self.state_path.read_text())

    def save(self, state) -> None:
        save_state(self.directory, state)

    def log(self, program: str, argv: list[str]) -> None:
        entry = {
            "program": program,
            "argv": argv,
            "env": {name: os.environ[name] for name in LOGGED_VARIABLES if name in os.environ},
            "ngterm": sorted(name for name in os.environ if name.startswith("NGTERM_")),
        }
        with open(self.directory / "calls.jsonl", "a", encoding="utf-8") as log:
            log.write(json.dumps(entry) + "\n")


def _reply(result=None, error=None) -> int:
    if error is not None:
        print(_encode({"ok": False, "error": error}))
        return 1
    print(_encode({"ok": True, "result": result} if result is not None else {"ok": True}))
    return 0


def _new_session(state, name: str, cwd: str, source=None) -> dict:
    identity = uuid.uuid4()
    session = {
        "id": str(uuid.uuid4()).upper(),
        "name": name,
        "windowID": state["window"]["id"],
        "windowName": state["window"]["name"],
        "workspaceID": state["workspace"]["id"],
        "workspaceName": state["workspace"]["name"],
        "cwd": cwd,
        "panes": [{"pane": "left", "daemon": f"agterm-{identity.hex}"}],
    }
    if source is not None:
        session["duplicateOf"] = source
    state["sessions"].append(session)
    state["daemons"].append(session["panes"][0]["daemon"])
    return session


def _endpoint(state) -> dict:
    return {"executable": state["zmx"], "socketDirectory": state["socketDirectory"]}


def _live_sessions(state) -> list[dict]:
    alive = set(state["daemons"])
    return [s for s in state["sessions"] if all(pane["daemon"] in alive for pane in s["panes"])]


def listing(state) -> dict:
    """`zmx tree --json`'s answer for `state`: the sessions whose every daemon runs, a top-level one with its
    companions, then the app's pages, a top-level one always and a companion one under a listed parent
    (`RemoteTreeMerger.candidates`). A row's companions are every session and page it heads, listed or not
    (`RemoteTree.members`); the stand-in keeps its sessions before its pages, where agterm keeps the workspace's
    order."""
    private = {"duplicateOf", "snapshot", "customName", "automaticName"}
    handed = {"file", "overlay", "acceptFiles"}
    pages = state.get("pages", [])
    live = _live_sessions(state)

    def members(row) -> list[dict]:
        return [{"id": member["id"], "name": member["name"]} for member in [*state["sessions"], *pages]
                if member.get("parent") == row["id"]]

    def session_row(session) -> dict:
        row = {k: v for k, v in session.items() if k not in private}
        if "parent" not in session:
            row["companions"] = members(session)
        return row

    sessions = [session_row(s) for s in live]
    attachable = {s["id"] for s in live} | {page["id"] for page in pages if "parent" not in page}
    for page in pages:
        if page.get("parent", page["id"]) not in attachable:
            continue
        row = {**{k: v for k, v in page.items() if k not in handed}, "panes": [], "content": "page"}
        if "parent" not in page:
            row["companions"] = members(page)
        sessions.append(row)
    remote = {"endpoint": _endpoint(state), "presentation": PRESENTATION_VERSION, "sessions": sessions}
    if state.get("headless"):
        remote["headless"] = True
    return {"ok": True, "result": {"remote": remote}}


def save_state(directory: Path, state) -> None:
    """The state, and the listing the `agtermctl` wrapper prints without starting Python (`listing.json`)."""
    _write_json(directory / "state.json", state)
    temporary = directory / f"listing.{os.getpid()}.tmp"
    temporary.write_text(_encode(listing(state)) + "\n")
    os.replace(temporary, directory / "listing.json")


def agtermctl(machine: Machine, argv: list[str]) -> int:
    machine.log("agtermctl", argv)
    words = [word for word in argv if word != "--json"]
    state = machine.state()
    if not state.get("running", True):
        print("Error: agterm is not running", file=sys.stderr)
        return 1
    if words[:2] == ["zmx", "tree"]:
        print(_encode(listing(state)))
        return 0
    if words[:2] == ["zmx", "present"] and len(words) == 3:
        return present(machine, state, words[2])
    if words == ["version"]:
        version = {"app": {**APP, "version": state.get("release", APP["version"])}}
        if state.get("headless"):
            version.update(headless=True, versions=_versions(state))
        elif _serves_windows(state):
            version["macCatalog"] = _versions(state)
        return _reply(version)
    if words == ["window", "list"] and not state.get("headless"):
        return _reply({"windows": [{"id": window["id"], "name": window["name"], "open": True, "active": at == 0}
                                   for at, window in enumerate(_windows(state))]})
    if words[:2] == ["catalog", "subscribe"] and (state.get("headless") or _serves_windows(state)):
        return catalog_subscribe(machine)
    if words[:2] == ["session", "rename"] and "--op-id" in words and state.get("headless"):
        return _rename_operation(machine, state, words[2:])
    if words[:2] == ["restore", "mode"]:
        # `ControlRestoreStatus` (ControlPayloads.swift)
        mode = state.get("restore", "live")
        return _reply(
            {"restore": {"configured": mode, "requestedAtLaunch": mode, "active": mode, "restartRequired": False}}
        )
    if words[:2] == ["session", "new"]:
        if "--attach-pending" in words and _release(state) < ATTACH_PENDING_SINCE:
            print("Error: Unknown option '--attach-pending'", file=sys.stderr)
            return 64
        session = _new_session(state, f"agterm {len(state['sessions']) + 1}", state["home"])
        machine.save(state)
        return _reply({"id": session["id"]})
    if words[:3] == ["session", "duplicate", "--target"] and len(words) == 4:
        source = next((s for s in state["sessions"] if s["id"] == words[3]), None)
        if source is None:
            return _reply(error="no such session")
        session = _new_session(state, f"{source['name']} copy", source["cwd"], source=source["id"])
        machine.save(state)
        return _reply({"id": session["id"]})
    # `--terminate` (#999, `session.terminate`) also ends the session where the app attached it from
    close = [word for word in words if word != "--terminate"]
    if close[:3] == ["session", "close", "--target"] and len(close) == 4:
        source = next((s for s in state["sessions"] if s["id"] == close[3]), None)
        if source is None:
            return _reply(error="no such session")
        state["sessions"].remove(source)
        end_daemons(machine.directory, state, {pane["daemon"] for pane in source["panes"]}, machine.save)
        return _reply({"id": source["id"]})
    if words[:3] == ["session", "overlay", "page-attach"]:
        accepts = "--accept-files" in words
        if accepts and _release(state) < ACCEPT_FILES_SINCE:
            print("Error: Unknown option '--accept-files'", file=sys.stderr)
            return 64
        plain = [word for word in words if word != "--accept-files"]
        if plain[3:4] == ["--target"] and len(plain) == 5:
            return _page_attach(machine, state, plain[4], accepts)
    if words[:3] == ["session", "overlay", "page-serve"] and len(words) == 4:
        return _page_serve(machine, words[3])
    if words[:3] == ["session", "overlay", "run-job"] and len(words) == 4:
        sys.stdout.write(f"agterm overlay job {words[3]}\n")
        sys.stdout.flush()
        os.execv("/bin/sh", ["/bin/sh", "-c", "read line; printf 'overlay read %s\\n' \"$line\""])
    print(f"Error: the stand-in agterm does not answer {' '.join(words)!r}", file=sys.stderr)
    return 64


def _page_attach(machine: Machine, state, target: str, accepts: bool) -> int:
    """`PageAttachmentBook.offer`: the page of an HTML file, as a Mac page opened with `session companion page`
    gives it, and a token for one `page-serve` claim. A page that takes dropped files goes only to a viewer that says it
    shows one (`acceptRefusal`)."""
    page = next((p for p in state.get("pages", []) if p["id"] == target), None)
    if page is None:
        known = any(s["id"] == target for s in state["sessions"])
        return _reply(error="not a page session" if known else "no such session")
    if page.get("acceptFiles") and not accepts:
        return _reply(error="this page takes dropped files, which needs a newer agterm on the Mac showing it")
    token = str(uuid.uuid4()).upper()
    state.setdefault("pageOffers", {})[token] = page["id"]
    machine.save(state)
    handed = {
        "page": page["overlay"], "token": token, "source": {"file": {"path": page["file"]}},
        "identity": Path(page["file"]).name, "chromeless": False, "javascript": True, "navigation": True,
        "browse": False, "persistent": False, "follow": False,
    }
    if page.get("acceptFiles"):
        handed["acceptFiles"] = True
    result = {"id": page["id"], "companionPage": handed}
    if "parent" in page:
        result["parent"] = page["parent"]
    return _reply(result)


def _page_serve(machine: Machine, token: str) -> int:
    """`page-serve TOKEN`: a token is claimed once; a refused one exits 1 with nothing on stdout."""
    state = machine.state()
    page_id = state.get("pageOffers", {}).pop(token, None)
    page = next((p for p in state.get("pages", []) if p["id"] == page_id), None)
    machine.save(state)
    if page is None:
        print("error: page not claimable", file=sys.stderr)
        return 1
    folder = Path(page["file"]).parent
    for line in sys.stdin:
        frame = json.loads(line) if line.strip() else {}
        if frame.get("kind") != "resource":
            continue
        for answer in _resource(folder, frame["id"], frame.get("path", "")):
            sys.stdout.write(_encode(answer) + "\n")
        sys.stdout.flush()
    return 0


def _resource(folder: Path, request: int, path: str) -> list[dict]:
    """A file page's resource (`PageServeStream`): a file inside the page's folder, in chunks of at most
    `maxChunkBytes`."""
    file = Path(path).resolve()
    if not file.is_relative_to(folder.resolve()):
        return [{"kind": "failure", "id": request, "error": "file is outside the page's folder"}]
    try:
        data = file.read_bytes()
    except OSError:
        return [{"kind": "failure", "id": request, "error": "file cannot be read"}]
    mime = "text/html" if file.suffix in (".html", ".htm") else "application/octet-stream"
    chunks = [
        {"kind": "chunk", "id": request, "data": base64.b64encode(data[at : at + MAX_CHUNK_BYTES]).decode("ascii")}
        for at in range(0, len(data), MAX_CHUNK_BYTES)
    ]
    return [{"kind": "head", "id": request, "mimeType": mime}, *chunks, {"kind": "end", "id": request}]


def _release(state) -> tuple[int, ...]:
    """The release the app answers as: `APP`'s, or an older one the state names."""
    return tuple(int(part) for part in state.get("release", APP["version"]).split("."))


def _supported_kinds(state) -> list[str]:
    """The stream kinds of the release the app answers as."""
    release = _release(state)
    return [kind for kind in SUPPORTED_KINDS if release >= KINDS_SINCE.get(kind, (0,))]


def _serves_windows(state) -> bool:
    """Whether the Mac app serves its windows as remote windows."""
    return not state.get("headless") and _release(state) >= MAC_CATALOG_SINCE


def _versions(state) -> dict:
    # `CatalogVersions` (`ServerCatalog.swift`, `macCatalogVersions`); `server` is the release the app answers as
    server = state.get("release", APP["version"])
    versions = {"server": server, "protocol": PRESENTATION_VERSION, "catalog": CATALOG_VERSION}
    current = _release(state) >= CATALOG_WINDOWS_SINCE
    if current:
        versions["statusSince"] = True
    if _serves_windows(state):
        versions["live"] = _live(state)
        if current:
            versions["windows"] = True
    return versions


def _live(state) -> bool:
    return state.get("restore", "live") == "live"


def _windows(state) -> list[dict]:
    return [state["window"], *state.get("otherWindows", [])]


def _origin_window(state, host: str, named: str | None) -> tuple[str | None, str | None]:
    """`WindowLibrary.originCatalogStore`: the id of the Mac app's window that a hello names, or why none is served."""
    if not _live(state):
        return None, f"{host} does not run Live sessions, which a remote window needs"
    if named is None:
        return None, f"the request names no window on {host}"
    found = next((window["id"] for window in _windows(state) if window["id"].upper() == named.upper()), None)
    return found, None if found else f"{host} has no window {named}"


def _pane_identity(daemon: str) -> str:
    return str(uuid.UUID(daemon.removeprefix("agterm-"))).upper()


def _catalog_fields(session) -> dict:
    """`CatalogSessionFields` of a live session: its resolved name, its manual one, its parent, its primary pane and its
    split."""
    layout = _layout(session)
    split = {key: layout[key] for key in ("primary", "shown", "axis") if key in layout}
    return {
        "id": session["id"],
        "name": session["name"],
        "customName": manual_name(session),
        "cwd": session["cwd"],
        **_parent(session),
        **split,
        "lifecycle": "live",
    }


def _parent(row) -> dict:
    return {"parent": row["parent"]} if "parent" in row else {}


def _catalog_session(state, session) -> dict:
    panes = [
        {"identity": _pane_identity(pane["daemon"]), "daemon": pane["daemon"], "endpoint": _endpoint(state)}
        for pane in session["panes"]
    ]
    return {**_catalog_fields(session), "panes": panes}


def _catalog_page(state, page) -> dict:
    """A page's row (`CatalogProjection.session`): it has no pane, and its own id is its primary."""
    return {
        "id": page["id"],
        "name": page["name"],
        "customName": manual_name(page),
        "cwd": page["cwd"],
        **_parent(page),
        "primary": page["id"],
        "shown": False,
        "lifecycle": "live",
        "page": {"kind": "file", "identity": Path(page["file"]).name, "endpoint": _endpoint(state)},
        "panes": [],
    }


def catalog_snapshot(state, window: str | None = None, page_rows: bool = False) -> dict:
    """`CatalogSnapshot` of the live sessions, `window`'s when given (then its id is the catalog's, `OriginCatalog`), in
    the app's one workspace. The pages follow only for a viewer with `page_rows`; for another one a companion of a page
    is top-level (`CatalogHub.withoutPageRows`)."""
    sessions = [_catalog_session(state, s) for s in _live_sessions(state) if window in (None, s["windowID"])]
    pages = [_catalog_page(state, p) for p in state.get("pages", []) if window in (None, p["windowID"])]
    if page_rows:
        sessions += pages
    else:
        hidden = {page["id"] for page in pages}
        for session in sessions:
            if session.get("parent") in hidden:
                del session["parent"]
    workspace = {"id": state["workspace"]["id"], "name": state["workspace"]["name"], "sessions": sessions}
    return {
        "epoch": state["epoch"],
        "rev": state.get("catalogRev", 0),
        "catalogID": window or state["catalogID"],
        "versions": _versions(state),
        "workspaces": [workspace],
    }


def _flags(words: list[str]) -> tuple[dict[str, str], list[str]]:
    """`--flag value` pairs up to `--`, and the operands after it."""
    flags, operands = {}, []
    if "--" in words:
        at = words.index("--")
        words, operands = words[:at], words[at + 1 :]
    for flag, value in zip(words[::2], words[1::2]):
        flags[flag] = value
    return flags, operands


def _rename_operation(machine: Machine, state, words: list[str]) -> int:
    """`session.rename` sent with an operation id (`ControlServer+RemoteCatalog`): the delta it makes is sent at the
    next revision, which the receipt names."""
    flags, operands = _flags(words)
    session = next((s for s in state["sessions"] if s["id"] == flags.get("--target")), None)
    if session is None or len(operands) != 1:
        return _reply(error="no such session")
    receipt = {"opID": flags["--op-id"], "epoch": flags.get("--epoch", "")}
    if receipt["epoch"] != state["epoch"]:
        return _reply({"id": session["id"], "receipt": {**receipt, "outcome": "fenced"}})
    name_session(session, operands[0])
    state["catalogRev"] = state.get("catalogRev", 0) + 1
    delta = {"kind": "session.changed", "epoch": state["epoch"], "rev": state["catalogRev"],
             "session": _catalog_fields(session)}
    machine.save(state)
    with open(machine.directory / "catalog.push.jsonl", "a", encoding="utf-8") as pending:
        pending.write(_encode(delta) + "\n")
    return _reply({"id": session["id"], "receipt": {**receipt, "outcome": "applied", "rev": state["catalogRev"]}})


def catalog_subscribe(machine: Machine) -> int:
    """One catalog stream: the viewer's hello, answered by hello and the snapshot, then pings, acks and the deltas
    appended to `catalog.push.jsonl` from the moment it opened."""
    push = machine.directory / "catalog.push.jsonl"
    push.touch()
    offset = push.stat().st_size
    received = machine.directory / "catalog.received.jsonl"
    lock = threading.Lock()
    done = threading.Event()
    greeted = threading.Event()

    def send(frame) -> None:
        with lock:
            try:
                sys.stdout.write(_encode(frame) + "\n")
                sys.stdout.flush()
            except (BrokenPipeError, ValueError):
                done.set()

    def reader() -> None:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            with open(received, "a", encoding="utf-8") as log:
                log.write(line + "\n")
            frame = json.loads(line)
            kind = frame.get("kind")
            if not greeted.is_set():
                if kind != "hello":
                    break
                state = machine.state()
                window = None
                if _serves_windows(state):
                    window, refusal = _origin_window(state, machine.directory.name, frame["hello"].get("window"))
                    if refusal is not None:
                        send({"kind": "refused", "reason": refusal, "final": True})
                        break
                send({"kind": "hello", "hello": {"version": CATALOG_VERSION, "epoch": state["epoch"],
                                                 "versions": _versions(state)}})
                page_rows = frame["hello"].get("pageRows") is True
                send({"kind": "snapshot", "snapshot": catalog_snapshot(state, window, page_rows)})
                greeted.set()
            elif kind == "ping":
                send({"kind": "ack"})
        done.set()

    threading.Thread(target=reader, daemon=True).start()
    _tail_push(push, offset, done, greeted, CATALOG_PING_SECONDS, send, lambda: send({"kind": "ping"}))
    return 0


def _tail_push(push, offset: int, done, greeted, ping_seconds: float, send_frame, send_ping) -> None:
    """Sends each frame appended to `push` past `offset`, and a ping every `ping_seconds`, until `done`; nothing goes
    out before `greeted`, so what a test pushes meanwhile waits in the file."""
    last_ping = time.monotonic()
    while not done.wait(PUSH_POLL):
        if not greeted.is_set():
            last_ping = time.monotonic()
            continue
        with open(push, "rb") as pending:
            pending.seek(offset)
            chunk = pending.read()
        complete = chunk[: chunk.rfind(b"\n") + 1]
        offset += len(complete)
        for line in complete.decode().splitlines():
            if line.strip():
                send_frame(json.loads(line))
        if time.monotonic() - last_ping >= ping_seconds:
            send_ping()
            last_ping = time.monotonic()


def _accepted_shapes(kinds: list[str]) -> set[str]:
    shapes = set(EXPANDED_SHAPES if "status.shapes" in kinds else ORIGINAL_SHAPES)
    if "status.checkmark" in kinds:
        shapes.add("checkmark")
    return shapes


def _decodable(payload: dict, accepted: set[str]) -> dict:
    """`Subscriber.decodable`: a status whose shape the viewer does not accept loses the shape."""

    def clear(status):
        if isinstance(status, dict) and status.get("shape") and status["shape"] not in accepted:
            return {k: v for k, v in status.items() if k != "shape"}
        return status

    if "status" in payload:
        payload = {**payload, "status": clear(payload["status"])}
    if isinstance(payload.get("snapshot"), dict) and "status" in payload["snapshot"]:
        payload = {**payload, "snapshot": {**payload["snapshot"], "status": clear(payload["snapshot"]["status"])}}
    return payload


def _layout(session) -> dict:
    panes = [_pane_identity(pane["daemon"]) for pane in session["panes"]]
    layout = {"panes": panes, "primary": panes[0], "shown": len(panes) > 1}
    if len(panes) > 1:
        layout["axis"] = session.get("splitAxis", "horizontal")
    return layout


class PresentationOut:
    """The frames a presentation stream sends; `PresentationStream.finish`: nothing follows `ended`, neither a ping,
    an answer nor a later push."""

    def __init__(self, generation: int, out) -> None:
        self.generation = generation
        self.out = out
        self.accepted = set(ORIGINAL_SHAPES)
        self.done = threading.Event()
        self._lock = threading.Lock()
        self._revision = 0

    def send(self, kind: str, **payload) -> None:
        with self._lock:
            if self.done.is_set():
                return
            self._revision += 1
            frame = {"kind": kind, "gen": self.generation, "rev": self._revision, **_decodable(payload, self.accepted)}
            try:
                self.out.write(_encode(frame) + "\n")
                self.out.flush()
            except (BrokenPipeError, ValueError):
                self.done.set()
            if kind == "ended":
                self.done.set()


def manual_name(session) -> str:
    """The name that a person gave the session, `""` for none, as the two streams send it."""
    return session.get("customName", "")


def name_session(session, name: str) -> None:
    """Gives the session a manual name. A blank one clears it, and the automatic name shows again."""
    automatic = session.setdefault("automaticName", session["name"])
    session["customName"] = name.strip()
    session["name"] = manual_name(session) or automatic


def _presented(state, session_id: str) -> dict | None:
    """The session or the page of this id: agterm keeps both as sessions, and each has a presentation stream."""
    return next((s for s in [*state["sessions"], *state.get("pages", [])] if s["id"] == session_id), None)


def _rename(machine: Machine, session_id: str, rename: dict, permitted: bool) -> list[dict]:
    """The frames that answer a viewer's rename (`PresentationHub.receive`, `AppStore.applyPresenterRename`): a changed
    name, then the result; none from an app that does not answer."""

    def result(**outcome) -> dict:
        return {"kind": "rename.result", "rename": {"id": rename["id"], **outcome}}

    state = machine.state()
    session = _presented(state, session_id)
    if not permitted:
        return [result(error="another Mac presents this session")]
    if state.get("mute"):
        return []
    if session is None:
        return [result(error="the session is closing on its origin")]
    before = manual_name(session)
    name_session(session, rename["name"])
    machine.save(state)
    name = manual_name(session)
    return [*([{"kind": "name", "name": name}] if name != before else []), result(name=name)]


def present(machine: Machine, state, session_id: str) -> int:
    session = _presented(state, session_id)
    if session is None:
        print(f"Error: no such session: {session_id}", file=sys.stderr)
        return 1
    machine.present.mkdir(exist_ok=True)
    received = machine.present / f"{session_id}.received.jsonl"
    push = machine.present / f"{session_id}.push.jsonl"
    push.touch()
    offset = push.stat().st_size
    counter = machine.present / f"{session_id}.connections"
    generation = int(counter.read_text()) + 1 if counter.exists() else 1
    counter.write_text(str(generation))
    stream = PresentationOut(generation, sys.stdout)
    send = stream.send
    # set once hello and the snapshot are out: agterm's stream sends nothing else before them, and a viewer drops a
    # frame that comes before its hello (a HUD before the snapshot would be cleared by it)
    greeted = threading.Event()

    def reader() -> None:
        kinds: list[str] = []
        presents = False
        leaders: list[str] = []
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            with open(received, "a", encoding="utf-8") as log:
                log.write(line + "\n")
            frame = json.loads(line)
            kind = frame.get("kind")
            if not greeted.is_set():
                if kind != "hello":
                    break  # `PresentationStream.receive`: a stream that did not open with hello is closed
                hello = frame["hello"]
                kinds = [k for k in _supported_kinds(state) if k in hello.get("kinds", [])]
                stream.accepted = _accepted_shapes(kinds)
                version = min(PRESENTATION_VERSION, int(hello["version"]))
                send("hello", hello={"version": version, "kinds": kinds, "mode": hello["mode"]})
                current = _presented(machine.state(), session_id) or session
                snapshot = dict(current.get("snapshot", {}))
                if "panes" in current:
                    snapshot.setdefault("layout", _layout(current))
                if "name" in kinds:
                    snapshot.setdefault("name", manual_name(current))
                send("snapshot", snapshot=snapshot)
                greeted.set()
            elif kind == "ping":
                send("ack")
            elif kind == "presenter.acquire":
                # another viewer presents while the state says so (`PresentationHub.acquire`)
                presents = presents or not machine.state().get("presenterHeld")
                send("presenter.granted" if presents else "presenter.refused")
            elif kind == "lead.report" and "lead.report" in kinds:
                leaders = frame["lead"]["leaders"]
            elif kind == "rename" and "name" in kinds:
                for answer in _rename(machine, session_id, frame["rename"], bool(presents or leaders)):
                    send(**answer)
        stream.done.set()

    threading.Thread(target=reader, daemon=True).start()
    _tail_push(push, offset, stream.done, greeted, PING_SECONDS, lambda body: send(**body), lambda: send("ping"))
    return 0


def _alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


class Attach:
    """What an attach asks of the lead: its `ZMX_MANAGED` token, a claim, and the token of an earlier attach whose
    lead it takes back (`ZMX_MANAGED_RECLAIM`)."""

    def __init__(self, environ) -> None:
        self.token = environ.get("ZMX_MANAGED") or None
        self.claim = "ZMX_MANAGED_CLAIM" in environ
        self.reclaim = environ.get("ZMX_MANAGED_RECLAIM") or None

    def leads(self, lead: dict) -> bool:
        """zmx's `handleInit`: an unmanaged attach, a claim, or a reclaim the leader yields to. The window always
        leads when no attach does, so the lead is never vacant here."""
        yields = self.reclaim is not None and (lead["idle"] or lead.get("token") == self.reclaim)
        return self.token is None or self.claim or yields


def _change_lead(directory: Path, daemon: str, change=None) -> dict:
    """The daemon's lead in `leads.json`, `{"leader": WINDOW | pid, "generation": n, "token": t, "idle": b}`, after a
    leader that exited has left it to the window, which fills the vacancy idle; then `change(lead)` applied, which
    returns the lead to keep. The window's first attach of a daemon takes it vacant without a claim, so it leads idle
    too (`0008-reclaim-dropped-lead.patch`)."""
    import fcntl  # POSIX only: the module stays importable on Windows, where the suite collects it and runs none of it

    with open(directory / "leads.lock", "w", encoding="utf-8") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        path = directory / "leads.json"
        leads = json.loads(path.read_text()) if path.exists() else {}
        lead = leads.get(daemon, {"leader": WINDOW, "generation": 1, "idle": True})
        before = dict(lead)
        if isinstance(lead["leader"], int) and not _alive(lead["leader"]):
            lead = {"leader": WINDOW, "generation": lead["generation"] + 1, "idle": True}
        if change is not None:
            lead = change(lead)
        if lead != before or daemon not in leads:
            leads[daemon] = lead
            _write_json(path, leads)
        return lead


def _lead(machine: Machine, daemon: str, attach: Attach | None = None) -> tuple[dict, bool]:
    """The daemon's lead, and with `attach` whether this process took it."""
    took = [False]

    def take(lead: dict) -> dict:
        if attach is None or not attach.leads(lead):
            return lead
        took[0] = True
        return {"leader": os.getpid(), "generation": lead["generation"] + 1, "token": attach.token, "idle": False}

    return _change_lead(machine.directory, daemon, take), took[0]


def leader(directory: Path, daemon: str) -> int | None:
    """The pid of the attach that leads the daemon, while it runs; `None` while the window leads."""
    lead = _change_lead(directory, daemon)
    return lead["leader"] if isinstance(lead["leader"], int) else None


def end_daemons(directory: Path, state, daemons: set[str], save) -> None:
    """The daemons exit: they leave `state`, `save` stores it, and then the shell of each daemon's leading attach is
    hung up, so no attach sees a dead leader of a listed daemon (a follower sees its daemon gone by itself)."""
    state["daemons"] = [d for d in state["daemons"] if d not in daemons]
    save(state)
    for daemon in daemons:
        pid = leader(directory, daemon)
        if pid is not None:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGHUP)


def use_window(directory: Path, daemon: str) -> None:
    """A person at the Mac types into the daemon's pane in its window: a lead the window holds is no longer idle."""
    _change_lead(directory, daemon, lambda lead: {**lead, "idle": False})


def _tell(nonce: str, role: str, generation: int) -> None:
    sys.stdout.write(f"\x1b]2;zmx-role;{nonce}:{role}:{generation}\x1b\\")
    sys.stdout.flush()


def _follow(machine: Machine, daemon: str, nonce: str, generation: int) -> int:
    """A managed follower: its terminal raw as zmx's client sets it, everything it sends dropped, told each change of
    the lead; until its viewer hangs up or its daemon exits."""
    import tty  # POSIX only, as `fcntl` in `_change_lead`

    stdin = sys.stdin.fileno()
    if os.isatty(stdin):
        tty.setraw(stdin)
    sys.stdout.write(f"attached {daemon}\r\nagterm$ ")
    sys.stdout.flush()
    told = ("follower", generation)
    while True:
        ready, _, _ = select.select([stdin], [], [], LEAD_POLL)
        if ready:
            if not os.read(stdin, 4096):
                return 0
            continue
        if daemon not in machine.state()["daemons"]:
            return 0
        lead, _ = _lead(machine, daemon)
        role = ("follower", lead["generation"])
        if role != told:
            told = role
            _tell(nonce, *role)


def zmx(machine: Machine, argv: list[str]) -> int:
    machine.log("zmx", argv)
    if len(argv) < 2 or argv[0] != "attach":
        print("zmx: the stand-in answers attach only", file=sys.stderr)
        return 2
    daemon, command = argv[1], argv[2:]
    state = machine.state()
    if daemon not in state["daemons"] or daemon in state.get("vanished", []):
        # zmx creates a missing daemon running the command; the viewer's command is its create-only guard
        os.execv(command[0], command)
    attach = Attach(os.environ)
    lead, leads = _lead(machine, daemon, attach)
    if attach.token:
        _tell(attach.token, "leader" if leads else "follower", lead["generation"])
    if not leads:
        return _follow(machine, daemon, attach.token, lead["generation"])
    sys.stdout.write(f"attached {daemon}\r\n")
    sys.stdout.flush()
    os.execve("/bin/sh", ["/bin/sh", "-i"], {**os.environ, "PS1": "agterm$ ", "ENV": ""})
    return 0


def main() -> int:
    directory, program, *argv = sys.argv[1:]
    machine = Machine(Path(directory))
    return agtermctl(machine, argv) if program == "agtermctl" else zmx(machine, argv)


if __name__ == "__main__":
    sys.exit(main())
