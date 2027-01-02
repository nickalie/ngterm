"""The files of the state directory, read or blocked while the app runs.

A command can answer before its file is on the disk: the Rust build syncs and renames on a thread of its own. So a test
waits for the contents that it wants, never for the answer alone. To prove that something was not written, it first
waits for a later save of the same file."""

from __future__ import annotations

import contextlib
import json
import shutil
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

from agterm_conformance.command_line import read_written
from agterm_conformance.wait import DEFAULT_TIMEOUT, wait_until


def saved_json(path: Path) -> dict[str, Any]:
    """What the file holds now; nothing before its first save."""
    try:
        return json.loads(read_written(path))
    except FileNotFoundError:
        return {}


def wait_saved(path: Path, accept: Callable[[dict[str, Any]], Any], timeout: float = DEFAULT_TIMEOUT) -> dict[str, Any]:
    """The contents of the file `path`, once `accept` takes them."""

    def accepted() -> tuple[dict[str, Any]] | None:
        contents = saved_json(path)
        assert accept(contents), f"{path.name} holds {contents}"
        return (contents,)

    return wait_until(accepted, timeout)[0]


def wait_window_saved(state_dir: Path, window_id: str, text: str, timeout: float = DEFAULT_TIMEOUT) -> Path:
    """The file of the window `window_id`, once it holds `text`: the name or the id of what the test changed last. The
    case of both ids does not matter."""

    def holding() -> Path | None:
        files = (state_dir / "windows").glob("*.json")
        path = next((path for path in files if path.stem.lower() == window_id.lower()), None)
        return path if path is not None and text.lower() in read_written(path).lower() else None

    return wait_until(holding, timeout)


@contextlib.contextmanager
def blocked(path: Path) -> Iterator[Path]:
    """`path` a directory that no save can replace, its file put back afterwards.

    A save that waited can put the file back before the directory is there, so the swap repeats until it holds."""
    kept = path.with_name(f"{path.name}.kept")
    directory = path.with_name(f"{path.name}.blocked")
    directory.mkdir()
    (directory / "blocker").write_text("")

    def in_place() -> bool:
        try:
            with contextlib.suppress(FileNotFoundError):
                path.replace(kept)
            directory.rename(path)
        except (FileExistsError, NotADirectoryError, PermissionError) as error:
            raise AssertionError(f"a save came first: {error}") from error
        return True

    wait_until(in_place)
    try:
        yield path
    finally:
        shutil.rmtree(path)
        with contextlib.suppress(FileNotFoundError):
            kept.replace(path)
