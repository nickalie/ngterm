"""`state_files`: a state file whose save can come after the answer of its command, on the host's own files."""

import json
from pathlib import Path

import pytest
from agterm_conformance import state_files
from agterm_conformance.wait import WaitTimeout


def _save(path, **contents):
    """Puts the file in place as the app does: written beside it, then renamed."""
    temporary = path.with_name(f".{path.name}.tmp")
    temporary.write_text(json.dumps(contents))
    temporary.replace(path)


def test_a_file_before_its_first_save_holds_nothing(tmp_path):
    assert state_files.saved_json(tmp_path / "settings.json") == {}


def test_a_wait_gives_the_contents_that_a_later_save_brought(tmp_path):
    path = tmp_path / "settings.json"
    _save(path, density="default")
    seen = []

    def compact(settings):
        seen.append(settings)
        _save(path, density="compact", theme="kept")
        return settings["density"] == "compact"

    assert state_files.wait_saved(path, compact) == {"density": "compact", "theme": "kept"}
    assert seen[0] == {"density": "default"}


def test_a_wait_accepts_an_empty_file_and_names_the_last_contents_when_it_ends(tmp_path):
    path = tmp_path / "settings.json"
    assert state_files.wait_saved(path, lambda settings: "density" not in settings) == {}
    _save(path, density="default")
    with pytest.raises(WaitTimeout, match="settings.json holds {'density': 'default'}"):
        state_files.wait_saved(path, lambda settings: False, timeout=0)


def test_the_file_of_a_window_is_found_in_any_case_once_it_holds_the_text(tmp_path):
    (tmp_path / "windows").mkdir()
    path = tmp_path / "windows" / "AB-1.json"
    _save(tmp_path / "windows" / "CD-2.json", name="Renamed")
    with pytest.raises(WaitTimeout):
        state_files.wait_window_saved(tmp_path, "ab-1", "renamed", timeout=0)
    _save(path, name="old")
    with pytest.raises(WaitTimeout):
        state_files.wait_window_saved(tmp_path, "ab-1", "renamed", timeout=0)
    _save(path, name="Renamed")
    assert state_files.wait_window_saved(tmp_path, "ab-1", "renamed") == path


@pytest.mark.parametrize("before", [None, "old"])
def test_a_save_that_lands_during_the_swap_does_not_break_the_block(tmp_path, monkeypatch, before):
    path = tmp_path / "settings.json"
    if before is not None:
        _save(path, name=before)
    late = ["waited", "waited longer"]
    rename = Path.rename

    def after_a_save(source, target):
        if target == path and late:
            _save(path, name=late.pop(0))
        return rename(source, target)

    monkeypatch.setattr(Path, "rename", after_a_save)
    with state_files.blocked(path) as held:
        assert held == path and late == []
        with pytest.raises(OSError):
            _save(path, name="refused")
    assert state_files.saved_json(path) == {"name": "waited longer"}


@pytest.mark.parametrize("before", [None, "old"])
def test_a_block_leaves_the_directory_as_it_was(tmp_path, before):
    path = tmp_path / "settings.json"
    if before is not None:
        _save(path, name=before)
    with pytest.raises(RuntimeError), state_files.blocked(path):
        raise RuntimeError
    assert [entry.name for entry in tmp_path.iterdir()] == ([] if before is None else [path.name])
    assert state_files.saved_json(path) == ({} if before is None else {"name": before})
