"""Requests that a command refuses for an argument that is absent, empty or not one it takes. Each reads upstream's error
and changes nothing that the tree shows."""

import pytest
from agterm_conformance.match import assert_error, assert_ok, find_session

LONG = "x" * 10_000


def _case(command, args, error, name, since=None):
    marks = [pytest.mark.covers(command)] + ([pytest.mark.since(since)] if since else [])
    return pytest.param(command, args, error, id=name, marks=marks)


@pytest.mark.parametrize(
    ("command", "args", "error"),
    [
        _case("ask.result", {}, "ask.result requires an ask id", "ask-result"),
        _case("ask.cancel", {}, "ask.cancel requires an ask id", "ask-cancel"),
        _case("pick.result", {}, "pick.result requires a pick id", "pick-result"),
        _case("pick.cancel", {}, "pick.cancel requires a pick id", "pick-cancel"),
        _case("msg.send", {}, "msg.send requires a body", "send-no-body", "0.43.0"),
        _case("msg.send", {"body": "hi"}, "msg.send requires --to or --all", "send-to-nobody", "0.43.0"),
        _case(
            "msg.send",
            {"body": "hi", "recipients": ["a"], "all": True},
            "msg.send takes --to or --all, not both",
            "send-to-both",
            "0.43.0",
        ),
        _case(
            "msg.send",
            {"body": "hi", "recipients": ["a"], "workspace": "w"},
            "msg.send: --workspace narrows --all only",
            "send-workspace",
            "0.43.0",
        ),
        _case("msg.ack", {}, "msg.ack requires an identity: --as SESSION:PANE-ID", "ack-nobody", "0.43.0"),
        _case("debug.appearance", {"name": "dark"}, "debug.appearance is a UI-test-only seam", "appearance"),
    ],
)
def test_a_command_without_a_target_refuses_bad_arguments(ctl, command, args, error):
    assert_error(ctl.request(command, **args), error)


@pytest.mark.parametrize(
    ("command", "args", "error"),
    [
        _case("session.background", {"mode": "image"}, "session.background image requires a path", "no-image"),
        _case(
            "session.background",
            {"mode": "image", "path": "/tmp/a\nb.png"},
            "image path must not contain control characters",
            "image-control-character",
        ),
        _case(
            "session.background",
            {"mode": "image", "path": "/nowhere/a.gif"},
            "unsupported image (PNG or JPEG only): /nowhere/a.gif",
            "image-type",
        ),
        _case(
            "session.background",
            {"mode": "image", "path": "/nowhere/a.png"},
            "no such image file: /nowhere/a.png",
            "image-gone",
        ),
        _case("session.background", {"mode": "text", "text": ""}, "session.background text requires text", "no-text"),
        _case(
            "session.background", {"mode": "text", "text": "x", "color": "red"}, "invalid color: red (#rrggbb)", "color"
        ),
        _case(
            "session.move",
            {"to": "top", "targets": ["a", "b"]},
            "session.move --target can be repeated only with a workspace or --after/--before",
            "move-many-in-a-direction",
        ),
        _case("session.move", {"workspace": "w", "targets": []}, "session.move requires at least one --target", "move-none"),
        _case("session.search", {"to": "last"}, "session.search --to must be next|prev|close", "search-to"),
    ],
)
def test_a_session_command_refuses_bad_arguments(ctl, command, args, error):
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        before = find_session(ctl.tree(), sid)
        assert_error(ctl.request(command, sid, **args), error)
        after = find_session(ctl.tree(), sid)
        assert {key: after.get(key) for key in ("background", "search")} == {
            key: before.get(key) for key in ("background", "search")
        }
    finally:
        assert_ok(ctl.request("session.close", sid))


@pytest.mark.covers("session.background")
def test_a_background_text_is_limited_in_characters(ctl):
    sid = assert_ok(ctl.request("session.new"))["id"]
    try:
        response = ctl.request("session.background", sid, mode="text", text=LONG)
        assert_error(response, "session.background text too long (max 256 characters)")
        # characters are counted, not their bytes
        assert_ok(ctl.request("session.background", sid, mode="text", text="é" * 256))
        assert_error(
            ctl.request("session.background", sid, mode="text", text="é" * 513),
            "session.background text too long (max 256 characters)",
        )
    finally:
        assert_ok(ctl.request("session.close", sid))
