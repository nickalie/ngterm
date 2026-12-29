"""The cursor theme of a Linux ui instance, which the harness writes under the root of the instance: one plain square
for each shape, in a color of its own. An app that finds no theme shows one image for all shapes, and a host can have
none."""

from __future__ import annotations

import struct
from pathlib import Path

DIRECTORY, NAME = "cursor-themes", "conformance"
# the names that an app looks for -> ARGB; `left_ptr` is the arrow, which GPUI also shows for a name that is not here
COLORS = {
    "left_ptr": 0xFFFFFFFF,
    "text": 0xFFFF0000,
    "crosshair": 0xFF00FF00,
    "ew-resize": 0xFF0000FF,
    "pointer": 0xFFFFFF00,
}
SIZE = 16
IMAGE_TYPE = 0xFFFD0002


def variables(root: Path) -> dict[str, str]:
    return {"XCURSOR_PATH": str(root / DIRECTORY), "XCURSOR_THEME": NAME}


def write(root: Path) -> None:
    cursors = root / DIRECTORY / NAME / "cursors"
    cursors.mkdir(parents=True)
    for name, color in COLORS.items():
        (cursors / name).write_bytes(xcursor(color))


def xcursor(color: int) -> bytes:
    """An Xcursor file (Xcursor(3)): the header, a table of contents of one entry, and that entry's image."""
    header = struct.pack("<4s3I", b"Xcur", 16, 0x10000, 1)
    contents = struct.pack("<3I", IMAGE_TYPE, SIZE, len(header) + 12)
    hotspot, delay = (SIZE // 2, SIZE // 2), 0
    image = struct.pack("<9I", 36, IMAGE_TYPE, SIZE, 1, SIZE, SIZE, *hotspot, delay)
    return header + contents + image + struct.pack("<I", color) * SIZE**2
