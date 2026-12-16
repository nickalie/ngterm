"""The command palette's rows, read through any driver."""

import re

from agterm_conformance.drivers.base import Driver

_ROW = re.compile(r"^(palette-item-[^(]+)\(", re.MULTILINE)


def first_row_reads(ui: Driver, title: str) -> bool:
    """Whether the palette's first row shows `title` now. The builds give a catalog row different ids (the command's,
    the title), so this reads the row by place. It never waits: a caller polls it while the filter changes the rows."""
    ids = _ROW.findall(ui.tree_dump())
    # unwaited: the filter can remove the row after the dump
    row = next(iter(ui.all(ids[0])), None) if ids else None
    return row is not None and ui.texts(row)[:1] == [title]
