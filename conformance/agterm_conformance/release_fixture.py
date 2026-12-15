"""The stage under test as a release: the tree an official archive unpacks to, which the updater replaces as a whole,
and that archive at a later version. The compiled programs are the stage's own, so an install of the fixture shows in
`version`'s `installed` and never in the running build's version. Linux and Windows."""

from __future__ import annotations

import hashlib
import io
import os
import platform
import shutil
import sys
import tarfile
import zipfile
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

# Above every release.
VERSION = "99.0.0"
# The updater takes a release archive only in a directory with this name.
ROOT_NAME = "ngterm"
IDENTITY = Path("share/ngterm/app-BUILD")
MARKER = Path("share/ngterm/update-format")
# The start of the names of the updater's stages, beside the install.
STAGE_PREFIX = ".ngterm-update-"

WINDOWS = sys.platform == "win32"


def update_format() -> str:
    if WINDOWS:
        return "windows-archive\n"
    if sys.platform.startswith("linux"):
        return "linux-archive\n"
    raise ValueError(f"no release fixture on {sys.platform}")


def prefix(root: Path) -> Path:
    """The directory above `bin` in the release tree at `root`."""
    return root if WINDOWS else root / "usr"


def architecture() -> str:
    machine = platform.machine().lower()
    return {"amd64": "x86_64", "arm64": "aarch64"}.get(machine, machine)


def asset_name(version: str = VERSION) -> str:
    system, extension = ("windows", "zip") if WINDOWS else ("linux", "tar.gz")
    return f"ngterm-{version}-{system}-{architecture()}.{extension}"


def _files(stage: Path) -> Iterator[Path]:
    """The stage's files that a release has: the debug files that run-windows.sh adds are the suite's."""
    for directory, _, names in os.walk(stage):
        for name in sorted(names):
            if not name.endswith(".pdb"):
                yield (Path(directory) / name).relative_to(stage)


def _copy(source: Path, destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    try:
        os.link(source, destination)
    except OSError:
        shutil.copy2(source, destination)


def lay_out(stage: Path, root: Path) -> None:
    """The release tree of `stage` at `root`. It holds no link to a directory of the stage: the update helper removes
    the replaced tree recursively."""
    if root.name != ROOT_NAME:
        raise ValueError(f"the updater takes a release only in a directory named {ROOT_NAME}, not {root}")
    target = prefix(root)
    for file in _files(stage):
        if file == IDENTITY:
            (target / file).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(stage / file, target / file)
        else:
            _copy(stage / file, target / file)
    (target / MARKER).write_text(update_format())


def stages(root: Path) -> list[Path]:
    """The updater's stages beside the install at `root`."""
    return sorted(root.parent.glob(f"{STAGE_PREFIX}*"))


def installed(root: Path) -> str:
    """The version that the install at `root` records."""
    return (prefix(root) / IDENTITY).read_text().splitlines()[0]


@dataclass(frozen=True)
class Release:
    """A release archive on disk."""

    version: str
    name: str
    path: Path
    sha256: str


def build(stage: Path, directory: Path, version: str = VERSION) -> Release:
    """`stage` packed as the release `version`: only its identity differs."""
    path = directory / asset_name(version)
    commit = (stage / IDENTITY).read_text().splitlines()[1:2]
    changed = {
        IDENTITY: "\n".join([version, *commit, ""]).encode(),
        MARKER: update_format().encode(),
    }
    kept = [file for file in _files(stage) if file not in changed]
    base = prefix(Path(ROOT_NAME))
    if WINDOWS:
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=1) as archive:
            for file in kept:
                archive.write(stage / file, (base / file).as_posix())
            for file, data in changed.items():
                archive.writestr((base / file).as_posix(), data)
    else:
        with tarfile.open(path, "w:gz", compresslevel=1) as archive:
            for file in kept:
                archive.add(stage / file, (base / file).as_posix(), recursive=False)
            for file, data in changed.items():
                entry = tarfile.TarInfo((base / file).as_posix())
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
    with open(path, "rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    return Release(version, path.name, path, digest)
