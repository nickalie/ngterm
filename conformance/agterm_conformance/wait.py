"""Polling waits over the control socket: no test sleeps, every wait has a deadline and a diagnosis.

`events.read` never blocks and, without a cursor, subscribes from now with no history. A test therefore
takes `events_baseline()` before its action and hands that cursor to `wait_event`, so an event the action
emits before the wait starts is still in the window the wait scans.
"""

from __future__ import annotations

import json
import re
import threading
from collections import deque
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Protocol, TypeVar

from agterm_conformance import clock
from agterm_conformance.client import Response
from agterm_conformance.match import assert_ok, assert_subset, find_session

DEFAULT_TIMEOUT = 10.0
# A live pane's own attach can come late on a loaded runner.
OWN_LEAD_TIMEOUT = 30.0
POLL_INTERVAL = 0.05
REMOTES_TRIES = 3
# A cursor page bound; `events.read` accepts 1...1000.
PAGE_LIMIT = 1000
# How long one flip of `wait_pane_focus_settled`'s probe waits to be reported: past `pane.focused`'s 100 ms debounce,
# with room for a busy main loop. A miss costs only the next flip, never the wait.
PANE_FOCUS_FLIP_WAIT = 1.0
_SHOWN_CHARS = 2000
_SHOWN_EVENTS = 5
T = TypeVar("T")


class Requester(Protocol):
    def request(self, cmd: str, target: str | None = None, **args: Any) -> Response: ...


class FrameStream(Protocol):
    def read(self, timeout: float) -> dict[str, Any]: ...

    def send(self, frame: dict[str, Any]) -> None: ...


class WaitTimeout(AssertionError):
    pass


@dataclass(frozen=True)
class Cursor:
    """An `events.read` position: `after` is the last sequence already seen in app run `run`."""

    run: str
    after: int

    def past(self, event: Mapping[str, Any]) -> Cursor:
        """The cursor just after `event`, to wait for a later one."""
        return Cursor(self.run, int(event["seq"]))


def _pause(seconds: float) -> None:
    threading.Event().wait(seconds)


def wait_tree(
    client: Requester, predicate: Callable[[dict[str, Any]], Any], timeout: float = DEFAULT_TIMEOUT
) -> dict[str, Any]:
    """Poll `tree` until `predicate(result)` is truthy and return that result.

    A predicate may also assert: an AssertionError means "not yet", and the last one is in the timeout message.
    """
    deadline = clock.monotonic() + timeout
    last_result: dict[str, Any] | None = None
    last_failure = ""
    while True:
        response = client.request("tree")
        if not response.ok:
            raise AssertionError(f"tree failed while waiting: {response.error!r}")
        last_result = response.result or {}
        try:
            if predicate(last_result):
                return last_result
            last_failure = ""
        except AssertionError as error:
            last_failure = f"; last check: {error}"
        if clock.monotonic() >= deadline:
            raise WaitTimeout(
                f"tree did not satisfy {_describe(predicate)} within {timeout}s{last_failure}; "
                f"last tree: {_shown(last_result)}"
            )
        _pause(POLL_INTERVAL)


# Per pane, the session field that is reported only once the pane's terminal surface is up. A pane's slot (its
# `surfaces` entry, `hasSplit`, `scratch`) precedes its mount, so a command acting on the pane, or a read of its
# `paneID`, made before this field appears can answer `session not realized` or find no `paneID`.
MOUNTED_FIELD = {"left": "realized", "right": "splitFontSize", "scratch": "scratchFontSize"}


def wait_mounted(client: Requester, session_id: str, *panes: str, timeout: float = DEFAULT_TIMEOUT) -> dict[str, Any]:
    """Poll `tree` until each of `panes` (left|right|scratch) of `session_id` has its surface up; return that tree."""
    if unknown := [pane for pane in panes if pane not in MOUNTED_FIELD]:
        raise ValueError(f"no mount field for pane {unknown[0]!r}: use one of {sorted(MOUNTED_FIELD)}")

    def mounted(tree: dict[str, Any]) -> bool:
        node = find_session(tree, session_id)
        pending = [pane for pane in panes if not node.get(MOUNTED_FIELD[pane])]
        assert not pending, f"not mounted: {pending}"
        return True

    return wait_tree(client, mounted, timeout)


def wait_own_lead(
    client: Requester, session_id: str, *panes: str, timeout: float = OWN_LEAD_TIMEOUT
) -> dict[str, Any]:
    """Poll `tree` until the own client of each of `panes` (left|right|scratch) of `session_id` reports the lead; return
    that tree. The app's own attach claims the lead, so a second client that claims before that attach loses it."""

    def leads(tree: dict[str, Any]) -> bool:
        surfaces = {surface["kind"]: surface for surface in find_session(tree, session_id)["surfaces"]}
        roles = {pane: surfaces.get(pane, {}).get("lead") for pane in panes}
        assert set(roles.values()) == {"leader"}, f"lead {roles}"
        return True

    leads.__qualname__ = f"own clients of {session_id} leading {', '.join(panes)}"
    return wait_tree(client, leads, timeout)


def wait_response(
    client: Requester,
    cmd: str,
    target: str | None,
    accept: Callable[[Response], Any],
    timeout: float = DEFAULT_TIMEOUT,
    **args: Any,
) -> Response:
    """Repeat one request until `accept(response)` is truthy and return that response.

    For a reply that settles after the command that set it up, such as an overlay surface coming up. `accept` may
    also assert: an AssertionError means "not yet", and the last one is in the timeout message.
    """
    deadline = clock.monotonic() + timeout
    last_failure = ""
    while True:
        response = client.request(cmd, target, **args)
        try:
            if accept(response):
                return response
            last_failure = ""
        except AssertionError as error:
            last_failure = f"; last check: {error}"
        if clock.monotonic() >= deadline:
            raise WaitTimeout(
                f"{cmd} did not satisfy {_describe(accept)} within {timeout}s{last_failure}; "
                f"last reply: {_shown(response.raw)}"
            )
        _pause(POLL_INTERVAL)


def wait_remotes(
    client: Requester, conf: Path, text: str, entries: Sequence[Mapping[str, Any]], timeout: float = DEFAULT_TIMEOUT
) -> None:
    """Write `text` to `remotes.conf` at `conf` and wait until `remote.list` gives `entries`.

    The app checks one time which entries are this machine, and an ssh that a slow host starts too late leaves an entry
    a remote until the lines of the file change. So each of the later tries starts the file with one more comment line.
    """
    for comments in range(REMOTES_TRIES):
        tried = "#\n" * comments + text
        # a write of the same text can show the app an empty file after its old answer already passed
        if not conf.exists() or conf.read_text() != tried:
            conf.parent.mkdir(exist_ok=True)
            conf.write_text(tried)
        try:
            wait_response(client, "remote.list", None,
                          lambda response: assert_ok(response) == {"remotes": {"entries": list(entries)}}, timeout)
            return
        except WaitTimeout:
            if comments == REMOTES_TRIES - 1:
                raise


def wait_until(check: Callable[[], T], timeout: float = DEFAULT_TIMEOUT) -> T:
    """Call `check` until it returns something truthy, and return that.

    For an effect outside the socket, such as a file a hook or a custom command writes. `check` may also assert:
    an AssertionError means "not yet", and the last one is in the timeout message.
    """
    deadline = clock.monotonic() + timeout
    last_failure = ""
    while True:
        try:
            if value := check():
                return value
            last_failure = ""
        except AssertionError as error:
            last_failure = f"; last check: {error}"
        if clock.monotonic() >= deadline:
            raise WaitTimeout(f"{_describe(check)} did not hold within {timeout}s{last_failure}")
        _pause(POLL_INTERVAL)


def wait_cursor(client: Requester, target: str | None, column: int,
                timeout: float = DEFAULT_TIMEOUT, **args: Any) -> dict[str, Any]:
    """Wait for the zero-based cursor column exposed by surface.cursor (the protocol has no row)."""
    def reads(response: Response) -> bool:
        cursor = assert_ok(response).get("cursor")
        assert cursor == {"column": column}, f"last cursor: {cursor!r}"
        return True

    reads.__qualname__ = f"cursor of {target} at column {column}"
    response = wait_response(client, "surface.cursor", target, reads, timeout, **args)
    return response.result


def wait_frame(
    read: Callable[[float], dict[str, Any]],
    kind: str,
    send: Callable[[dict[str, Any]], None],
    timeout: float = DEFAULT_TIMEOUT,
) -> dict[str, Any]:
    """The next presentation frame of `kind`; pings are acked through `send` on the way, other frames skipped.

    One deadline for the whole wait: upstream pings every 10s, so a per-read timeout never expires.
    `read(seconds)` returns the next frame or raises once none came in time.
    """
    deadline = clock.monotonic() + timeout
    skipped: deque[str] = deque(maxlen=_SHOWN_EVENTS)
    while (remaining := deadline - clock.monotonic()) > 0:
        frame = read(remaining)
        if frame.get("kind") == kind:
            return frame
        if frame.get("kind") == "ping":
            send({"kind": "ack", "gen": frame["gen"], "rev": 0})
        skipped.append(str(frame.get("kind")))
    raise WaitTimeout(f"no {kind} frame within {timeout}s; last skipped: {list(skipped)}")


def frames_before_context(stream: FrameStream, fence: str, timeout: float = DEFAULT_TIMEOUT) -> list[dict[str, Any]]:
    """The frames `stream` got before the context frame carrying `fence`, pings included."""
    frames: list[dict[str, Any]] = []

    def read(seconds: float) -> dict[str, Any]:
        frame = stream.read(seconds)
        frames.append(frame)
        return frame

    while wait_frame(read, "context", stream.send, timeout).get("context") != fence:
        pass
    return frames[:-1]


def wait_text(
    client: Requester,
    target: str | None,
    pattern: str | re.Pattern[str],
    timeout: float = DEFAULT_TIMEOUT,
    **args: Any,
) -> re.Match[str]:
    """Poll `session.text` for `target` until `pattern` matches the pane text, and return the match.

    Fails fast on `ok:false`: a target that does not resolve cannot heal by polling.
    """
    regex = re.compile(pattern) if isinstance(pattern, str) else pattern
    deadline = clock.monotonic() + timeout
    while True:
        response = client.request("session.text", target, **args)
        if not response.ok:
            raise AssertionError(f"session.text failed while waiting: {response.error!r}")
        text = (response.result or {}).get("text")
        if not isinstance(text, str):
            raise AssertionError(f"session.text returned no text: {response.raw}")
        if found := regex.search(text):
            return found
        if clock.monotonic() >= deadline:
            raise WaitTimeout(
                f"session.text of {target} did not match {regex.pattern!r} within {timeout}s; "
                f"last text: {text[-_SHOWN_CHARS:]!r}"
            )
        _pause(POLL_INTERVAL)


def events_baseline(client: Requester) -> Cursor:
    """Anchor at the ring's tail before the action under test."""
    response = client.request("events.read")
    batch = _batch(response, "events baseline")
    return Cursor(run=batch["run"], after=int(batch["next"]))


def wait_event(
    client: Requester,
    cursor: Cursor,
    kind: str,
    match: Mapping[str, Any] | Callable[[dict[str, Any]], Any] | None = None,
    timeout: float = DEFAULT_TIMEOUT,
) -> dict[str, Any]:
    """The first `kind` event after `cursor` that `match` accepts: a subset of the event, or a predicate."""
    deadline = clock.monotonic() + timeout
    after = cursor.after
    rejected: list[dict[str, Any]] = []
    while True:
        response = client.request("events.read", run=cursor.run, after=str(after), kinds=[kind], limit=PAGE_LIMIT)
        batch = _batch(response, f"waiting for {kind}")
        next_after = _checked_page(batch, cursor.run, after, kind)
        for event in batch["items"]:
            if _accepts(match, event):
                return event
            rejected.append(event)
        after = next_after
        if clock.monotonic() >= deadline:
            seen = (
                f"{len(rejected)} non-matching, last: {_shown(rejected[-_SHOWN_EVENTS:])}"
                if rejected
                else "none of that kind"
            )
            wanted = f" matching {_describe(match)}" if match is not None else ""
            raise WaitTimeout(f"no {kind} event{wanted} within {timeout}s after seq {cursor.after}; saw {seen}")
        _pause(POLL_INTERVAL)


def wait_pane_focus_settled(client: Requester, timeout: float = DEFAULT_TIMEOUT) -> int:
    """Wait until the frontmost window's `pane.focused` debounce has checked every session it holds now, and return
    the sequence of the event that shows it.

    Upstream's store joins a session into its selection baseline only at that debounce's check, which reports
    nothing, so a split right after `session.new` goes unreported there. This opens a probe session after the
    caller's, splits it and flips its selection until a flip is reported: the probe was in the baseline by then, so
    an earlier check held every session created before it, and the reporting check reported each earlier move. The
    probe is closed again, which reports no selection.
    """
    probe = assert_ok(client.request("session.new"))["id"]
    try:
        assert_ok(client.request("session.split", probe, mode="on"))
        wait_mounted(client, probe, "left", "right", timeout=timeout)
        deadline = clock.monotonic() + timeout
        pane = "left"
        while True:
            cursor = events_baseline(client)
            assert_ok(client.request("session.focus", probe, pane=pane))
            wanted = {"session": probe, "payload": {"pane": pane}}
            try:
                return int(wait_event(client, cursor, "pane.focused", wanted, PANE_FOCUS_FLIP_WAIT)["seq"])
            except WaitTimeout as missed:
                if clock.monotonic() >= deadline:
                    raise WaitTimeout(
                        f"no flip of probe session {probe} reported as pane.focused within {timeout}s"
                    ) from missed
            pane = "right" if pane == "left" else "left"
    finally:
        assert_ok(client.request("session.close", probe))


def _batch(response: Response, context: str) -> dict[str, Any]:
    # A cursor failure (run changed, expired, ahead) cannot heal by polling: fail with the anchor.
    if not response.ok:
        raise AssertionError(f"events.read failed {context}: {response.error!r}, result {response.result}")
    batch = (response.result or {}).get("events")
    if not isinstance(batch, Mapping) or not {"run", "next", "items"} <= batch.keys():
        raise AssertionError(f"events.read returned no event batch {context}: {response.raw}")
    return dict(batch)


def _checked_page(batch: Mapping[str, Any], run: str, after: int, kind: str) -> int:
    """The validated `next` of a whole `events.read` page, checked before any event of it is used.

    The run, the kinds filter and the cursor bounds are behavior under test, not something to trust:
    a `next` behind `after` would re-read events from before the baseline.
    """
    asked = f"events.read run {run} after seq {after} kinds [{kind!r}]"
    if batch["run"] != run:
        raise AssertionError(f"{asked} returned run {_shown(batch['run'])}")
    next_seq = batch["next"]
    if isinstance(next_seq, bool) or not isinstance(next_seq, int) or next_seq < after:
        raise AssertionError(f"{asked} returned next {_shown(next_seq)}")
    for event in batch["items"]:
        if not isinstance(event, Mapping) or event.get("kind") != kind:
            raise AssertionError(f"{asked} returned an event of another kind: {_shown(event)}")
        seq = event.get("seq")
        if isinstance(seq, bool) or not isinstance(seq, int) or not after < seq <= next_seq:
            raise AssertionError(f"{asked} returned next {next_seq} with an event outside it: {_shown(event)}")
    return next_seq


def _accepts(match: Mapping[str, Any] | Callable[[dict[str, Any]], Any] | None, event: dict[str, Any]) -> bool:
    if match is None:
        return True
    if callable(match):
        try:
            return bool(match(event))
        except AssertionError:
            return False
    try:
        assert_subset(event, match)
    except AssertionError:
        return False
    return True


def _describe(what: Any) -> str:
    if isinstance(what, Mapping):
        return _shown(what)
    return getattr(what, "__qualname__", None) or repr(what)


def _shown(value: Any) -> str:
    text = json.dumps(value, default=repr, sort_keys=True)
    return text if len(text) <= _SHOWN_CHARS else text[:_SHOWN_CHARS] + "..."
