"""`paste receive` (upstream's #1035): the files a desktop sends over ssh for a paste or drop into a pane whose program
runs on this host. Local-only: it reads a paste bundle on standard input, stages it in a private folder and prints the
staged paths, or the reason there are none, as one JSON line; a refusal exits 1. The bundle's version line names the
implementation (`ngterm-paste 1`, upstream's `agterm-paste 1`)."""

import json
import shutil
from pathlib import Path

import pytest
from agterm_conformance.ported_ahead import ported_ahead


def _bundle(adapter, *entries):
    """A bundle of `(header, body)` entries under the implementation's version line."""
    lines = [f"{adapter.app_dir_name}-paste 1\n"]
    for header, body in entries:
        lines.append(json.dumps(header, sort_keys=True, separators=(",", ":")) + "\n" + body)
    return "".join(lines)


def _receive(cli, bundle):
    result = cli.local("paste", "receive", input=bundle.encode())
    assert result.stderr == "", result.stderr
    assert result.stdout.endswith("\n") and result.stdout.count("\n") == 1, result.stdout
    return result.returncode, json.loads(result.stdout)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:paste receive")
def test_a_bundle_is_staged_one_folder_per_item_and_its_paths_printed(cli, adapter):
    bundle = _bundle(
        adapter,
        ({"root": 0, "path": "a b.txt", "kind": "file", "size": 5}, "hello"),
        ({"root": 1, "path": "pics", "kind": "dir", "size": 0}, ""),
        ({"root": 1, "path": "pics/x.txt", "kind": "file", "size": 3}, "why"),
    )
    status, reply = _receive(cli, bundle)
    assert status == 0, reply
    paths = [Path(path) for path in reply["paths"]]
    try:
        assert [path.name for path in paths] == ["a b.txt", "pics"]
        assert [path.parent.name for path in paths] == ["0", "1"]
        assert paths[0].parent.parent == paths[1].parent.parent
        assert paths[0].read_text() == "hello"
        assert (paths[1] / "x.txt").read_text() == "why"
    finally:
        shutil.rmtree(paths[0].parent.parent, ignore_errors=True)


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:paste receive")
@pytest.mark.parametrize(
    ("entries", "error"),
    [
        pytest.param([], "nothing to paste", id="empty"),
        pytest.param([({"root": 0, "path": "../x", "kind": "file", "size": 0}, "")], "unsafe path in paste: ../x",
                     id="unsafe-path"),
        pytest.param([({"root": 0, "path": "a", "kind": "file", "size": 5}, "abc")], "paste data ended early",
                     id="truncated"),
        pytest.param([({"root": 1, "path": "a", "kind": "file", "size": 0}, "")], "malformed paste entry header",
                     id="skipped-root"),
    ],
)
def test_a_bundle_it_cannot_place_safely_prints_the_reason_and_stages_nothing(cli, adapter, entries, error):
    status, reply = _receive(cli, _bundle(adapter, *entries))
    assert (status, reply) == (1, {"error": error})


@pytest.mark.since("0.44.0")
@pytest.mark.covers("cli:paste receive")
def test_another_format_is_refused(cli):
    result = cli.local("paste", "receive", input=b"some-other-paste 1\n")
    assert (result.returncode, result.stdout, result.stderr) == (1, '{"error":"unsupported paste format"}\n', "")


# -- ported ahead of the level: `paste receive` below 0.44.0 (ported_ahead)

test_a_bundle_is_staged_one_folder_per_item_and_its_paths_printed_below_the_level = ported_ahead(
    test_a_bundle_is_staged_one_folder_per_item_and_its_paths_printed
)
test_a_bundle_it_cannot_place_safely_prints_the_reason_and_stages_nothing_below_the_level = ported_ahead(
    test_a_bundle_it_cannot_place_safely_prints_the_reason_and_stages_nothing
)
test_another_format_is_refused_below_the_level = ported_ahead(test_another_format_is_refused)
