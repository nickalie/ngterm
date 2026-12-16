#!/usr/bin/env python3
"""Choose the report that judges the Windows viewer's run against its WSL 2 origin (cross-platform.yml).

    origin_attempt.py DIR

The job runs on up to three runners, as the setup of WSL 2 fails on some. DIR holds the artifacts of the attempts:
`windows-origin-began-N`, uploaded after the setup and before the first test, and `windows-origin-report-N`, the report
directory. The first attempt that began its tests is the one that counts, whatever a later one did: a test that fails,
or a run that ends with no report, never gets a second try. Prints that report's directory. Exits 2 when no attempt
began, or when the one that counts left no report.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

BEGAN, REPORT = "windows-origin-began-", "windows-origin-report-"


class NoReport(Exception):
    pass


def choose(directory: Path) -> Path:
    began = sorted(
        int(match.group(1)) for entry in directory.glob(f"{BEGAN}*")
        if (match := re.fullmatch(rf"{BEGAN}(\d+)", entry.name))
    )
    if not began:
        raise NoReport("no attempt set up its WSL 2 origin: the runners failed, and no test ran")
    report = directory / f"{REPORT}{began[0]}"
    if not (report / "nodeids.jsonl").is_file():
        raise NoReport(f"attempt {began[0]} began its tests and left no report")
    return report


def main(argv: list[str]) -> int:
    if len(argv) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    try:
        print(choose(Path(argv[0])))
    except NoReport as error:
        print(f"origin_attempt: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
