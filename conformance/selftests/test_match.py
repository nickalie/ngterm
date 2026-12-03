import re

import pytest

from agterm_conformance.client import Response
from agterm_conformance.match import (
    ANY,
    Unordered,
    active_session_id,
    active_workspace_id,
    assert_absent,
    assert_error,
    assert_ok,
    assert_subset,
    assert_version_result,
    find_session,
    held_interactions,
    named_workspaces,
    presenters_read,
    program_argv,
    session_ids,
    window_ids,
    workspace_ids,
    workspaces,
)


def response(raw: dict) -> Response:
    return Response(ok=raw["ok"], result=raw.get("result"), error=raw.get("error"), raw=raw)


TREE = {
    "tree": {
        "workspaces": [
            {"id": "w1", "name": "one", "active": False, "sessions": [{"id": "s1", "active": False}]},
            {
                "id": "w2",
                "name": "two",
                "active": True,
                "sessions": [{"id": "s2", "active": True, "splitRatio": 0.5}, {"id": "s3", "active": False}],
            },
        ],
        "sidebarVisible": True,
    }
}


def test_subset_match_ignores_extra_fields() -> None:
    assert_subset(TREE, {"tree": {"sidebarVisible": True, "workspaces": [{"id": "w1"}, {"name": "two"}]}})


def test_subset_unwraps_response() -> None:
    assert_subset(response({"ok": True, "result": TREE}), {"tree": {"sidebarVisible": True}})
    with pytest.raises(AssertionError, match="'no such session'"):
        assert_subset(response({"ok": False, "error": "no such session"}), {})


def test_subset_missing_field() -> None:
    with pytest.raises(AssertionError, match=r"\$\.tree\.idleMs: missing"):
        assert_subset(TREE, {"tree": {"idleMs": 3}})


def test_subset_wrong_value_reports_path() -> None:
    with pytest.raises(AssertionError, match=r"\$\.tree\.workspaces\[1\]\.name: expected 'one', got 'two'"):
        assert_subset(TREE, {"tree": {"workspaces": [{}, {"name": "one"}]}})


def test_subset_list_length_and_order() -> None:
    with pytest.raises(AssertionError, match="expected 1 items, got 2"):
        assert_subset([1, 2], [1])
    with pytest.raises(AssertionError, match=r"\$\[0\]: expected 2, got 1"):
        assert_subset([1, 2], [2, 1])


def test_subset_unordered() -> None:
    assert_subset([{"id": "a", "n": 1}, {"id": "b"}], Unordered([{"id": "b"}, {"id": "a"}]))
    with pytest.raises(AssertionError, match="no order"):
        assert_subset(["a", "b"], Unordered(["a", "c"]))
    with pytest.raises(AssertionError, match="in any order"):
        assert_subset(["a"], Unordered(["a", "a"]))


def test_subset_unordered_needs_backtracking() -> None:
    assert_subset([{"id": "a", "x": 1}, {"id": "a"}], Unordered([{"id": "a"}, {"id": "a", "x": 1}]))


def test_subset_any_requires_presence() -> None:
    assert_subset({"id": None}, {"id": ANY})
    with pytest.raises(AssertionError, match="missing"):
        assert_subset({}, {"id": ANY})


def test_subset_float_tolerance() -> None:
    assert_subset({"ratio": 0.5 + 1e-7}, {"ratio": 0.5})
    assert_subset({"ratio": 0.31}, {"ratio": 0.3}, tol=0.02)
    with pytest.raises(AssertionError, match="expected 0.5, got 0.5001"):
        assert_subset({"ratio": 0.5001}, {"ratio": 0.5})


def test_subset_whole_double_encoded_as_int() -> None:
    assert_subset({"fontSize": 13}, {"fontSize": 13.0})


def test_subset_bool_is_not_a_number() -> None:
    with pytest.raises(AssertionError):
        assert_subset({"split": 1}, {"split": True})
    with pytest.raises(AssertionError):
        assert_subset({"count": False}, {"count": 0})


def test_subset_type_mismatch() -> None:
    with pytest.raises(AssertionError, match="expected an object"):
        assert_subset({"tree": []}, {"tree": {}})
    with pytest.raises(AssertionError, match="expected a list"):
        assert_subset({"items": "ab"}, {"items": ["a", "b"]})


def test_absent() -> None:
    assert_absent(TREE, "tree.idleMs", "tree.workspaces.1.sessions.1.splitRatio")


def test_absent_but_present() -> None:
    with pytest.raises(AssertionError, match="splitRatio: expected omitted, got 0.5"):
        assert_absent(TREE, "tree.workspaces.1.sessions.0.splitRatio")


def test_absent_null_counts_as_present() -> None:
    with pytest.raises(AssertionError, match="expected omitted, got None"):
        assert_absent({"hud": None}, "hud")


def test_absent_missing_parent_fails() -> None:
    with pytest.raises(AssertionError, match="no 'tre'"):
        assert_absent(TREE, "tre.idleMs")
    with pytest.raises(AssertionError, match="no '5'"):
        assert_absent(TREE, "tree.workspaces.5.hud")


def test_absent_unwraps_response() -> None:
    assert_absent(response({"ok": True, "result": TREE}), "tree.idleMs")


def test_assert_ok() -> None:
    assert assert_ok(response({"ok": True, "result": {"a": 1}})) == {"a": 1}
    assert assert_ok(response({"ok": True})) == {}
    with pytest.raises(AssertionError, match="'no such session'"):
        assert_ok(response({"ok": False, "error": "no such session"}))


def test_error_allows_result() -> None:
    assert_error(response({"ok": False, "error": "cursor expired", "result": {"events": {}}}), "cursor expired")


def test_error_text_only_when_given() -> None:
    assert_error(response({"ok": False, "error": "could not decode request"}))


def test_error_wrong_text() -> None:
    with pytest.raises(AssertionError, match="expected 'x', got 'y'"):
        assert_error(response({"ok": False, "error": "y"}), "x")


def test_error_on_success() -> None:
    with pytest.raises(AssertionError, match="expected ok:false"):
        assert_error(response({"ok": True}))


def test_ids_from_tree() -> None:
    resp = response({"ok": True, "result": TREE})
    for source in (resp, TREE, TREE["tree"]):
        assert workspace_ids(source) == ["w1", "w2"]
        assert session_ids(source) == ["s1", "s2", "s3"]
    assert session_ids(TREE, workspace="w2") == ["s2", "s3"]
    assert active_workspace_id(TREE) == "w2"
    assert active_session_id(TREE) == "s2"
    assert find_session(TREE, "s3") == {"id": "s3", "active": False}


def test_the_top_level_sessions_are_a_workspace_node_but_no_named_workspace() -> None:
    root = {"id": "r", "name": "", "root": True, "active": False, "sessions": [{"id": "s9", "active": False}]}
    tree = {"tree": {"workspaces": [*TREE["tree"]["workspaces"], root]}}
    assert [node["id"] for node in workspaces(tree)] == ["w1", "w2", "r"]
    assert [node["id"] for node in named_workspaces(tree)] == ["w1", "w2"]
    assert workspace_ids(tree) == ["w1", "w2"]
    assert session_ids(tree)[-1] == "s9"


def test_held_interactions() -> None:
    held = {"workspaces": [{"id": "w", "active": True, "sessions": [
        {"id": "s1", "interactions": [{"kind": "ask", "state": "offered", "id": "a"},
                                      {"kind": "job", "state": "unpresented", "id": "j"}]},
        {"id": "s2"},
    ]}]}
    assert held_interactions(held, "s1") == [("ask", "offered"), ("job", "unpresented")]
    assert held_interactions(held, "s2") == []


def test_ids_errors() -> None:
    with pytest.raises(AssertionError, match="no workspace 'w9'"):
        session_ids(TREE, workspace="w9")
    with pytest.raises(AssertionError, match="found 0"):
        find_session(TREE, "s9")
    with pytest.raises(AssertionError, match="not a tree"):
        session_ids({"windows": []})
    with pytest.raises(AssertionError, match="one active session, found"):
        active_session_id({"workspaces": [{"id": "w", "active": True, "sessions": []}]})


def test_window_ids() -> None:
    result = {"windows": [{"id": "a", "open": True}, {"id": "b", "open": False}]}
    assert window_ids(result) == ["a", "b"]
    assert window_ids(response({"ok": True, "result": result})) == ["a", "b"]
    with pytest.raises(AssertionError, match="not a window list"):
        window_ids(TREE)


APP = {"app": {"version": "0.36.0", "commit": "abc1234"}}


@pytest.mark.parametrize(
    "result",
    [
        APP,
        {**APP, "conformance": {"parityLevel": "0.36.0", "capabilities": ["posix-shell"]}},
        {**APP, "conformance": {}},
        {**APP, "installed": {"version": "0.37.0"}, "conformance": {}},
        {**APP, "macCatalog": {"tree": 3}, "updates": {"automaticChecks": True}},
    ],
    ids=["reference", "rust-profile", "empty-profile", "installed", "catalog-and-updates"],
)
def test_version_result_accepts_app_and_an_optional_profile(result: dict) -> None:
    assert assert_version_result(response({"ok": True, "result": result})) == result


@pytest.mark.parametrize(
    ("result", "text"),
    [
        ({**APP, "build": "x"}, "unexpected keys ['build']"),
        ({**APP, "conformance": None}, "version.conformance"),
        ({**APP, "conformance": {"parityLevel": "latest"}}, "version.conformance"),
        ({**APP, "conformance": {"capabilities": "posix-shell"}}, "version.conformance"),
        ({"conformance": {"parityLevel": "0.36.0"}}, "version.app"),
        ({"app": {"version": ""}}, "version.app"),
        ({**APP, "installed": {"version": ""}}, "version.installed"),
        ({**APP, "installed": None}, "version.installed"),
        ({**APP, "macCatalog": None}, "version.macCatalog"),
        ({**APP, "updates": "on"}, "version.updates"),
    ],
    ids=[
        "extra-key",
        "null-profile",
        "bad-level",
        "bad-capabilities",
        "no-app",
        "empty-version",
        "empty-installed-version",
        "null-installed",
        "null-catalog",
        "text-updates",
    ],
)
def test_version_result_rejects(result: dict, text: str) -> None:
    with pytest.raises(AssertionError, match=re.escape(text)):
        assert_version_result(result)


def _presenting(presenters: dict | None) -> dict:
    session = {"id": "s1"} if presenters is None else {"id": "s1", "presenters": presenters}
    return {"workspaces": [{"id": "w1", "sessions": [session]}]}


@pytest.mark.parametrize(
    ("presenters", "expected", "read"),
    [
        ({"mirrors": 1, "viewers": 1}, {"mirrors": 1}, True),
        ({"mirrors": 1}, {"mirrors": 1}, True),
        ({"mirrors": 2, "viewers": 2}, {"mirrors": 1}, False),
        ({"mirrors": 0, "viewers": 0}, {"mirrors": 0, "presenter": True}, False),
        ({"mirrors": 0, "presenter": True, "viewers": 0}, {"mirrors": 0, "presenter": True}, True),
        ({"mirrors": 1, "presenter": True}, {"mirrors": 1}, False),
        (None, None, True),
        ({"mirrors": 1}, None, False),
        (None, {"mirrors": 1}, False),
    ],
    ids=[
        "extra-key",
        "exact",
        "other-count",
        "named-key-absent",
        "two-keys",
        "unexpected-presenter",
        "none",
        "not-none",
        "absent",
    ],
)
def test_presenters_read_ignores_only_viewers(presenters: dict | None, expected: dict | None, read: bool) -> None:
    assert presenters_read(_presenting(presenters), "s1", expected) is read


def test_program_argv_names_a_windows_image_by_its_program(monkeypatch: pytest.MonkeyPatch) -> None:
    from agterm_conformance import match

    path = [r"C:\Program Files\Git\usr\bin\Sleep.EXE", "600"]
    monkeypatch.setattr(match, "WINDOWS", True)
    assert program_argv(path) == ["sleep", "600"]
    assert program_argv(["cat"]) == ["cat"]
    assert program_argv(None) is None
    assert program_argv([]) == []
    monkeypatch.setattr(match, "WINDOWS", False)
    assert program_argv(path) == path
