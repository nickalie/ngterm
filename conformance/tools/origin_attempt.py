#!/usr/bin/env python3
"""Choose the report that judges the Windows viewer's run against its WSL 2 origin (cross-platform.yml).

    origin_attempt.py DIR

The job runs on up to three runners, as the setup of WSL 2 fails on some. DIR holds the artifacts of the attempts, where
R is the workflow's run attempt and N the job's number: the file `began-R-N`, uploaded after the setup and before the
first test, and the report directory `windows-origin-report-R-N`. The marker is found by its file name, because
download-artifact puts an artifact that is alone directly into DIR.

A partial re-run of the workflow keeps the artifacts of the earlier ones, so only the last run attempt that began tests
counts. In it the first job that began its tests is the one that counts, whatever a later one did: a test that fails, or
a run that ends with no report, never gets a second try. Prints that report's directory. Exits 2 when no attempt began,
or when the one that counts left no report.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

BEGAN = re.compile(r"began-(\d+)-(\d+)")


class NoReport(Exception):
    pass


def choose(directory: Path) -> Path:
    began = [
        (int(match.group(1)), int(match.group(2)))
        for entry in (*directory.glob("began-*"), *directory.glob("*/began-*"))
        if (match := BEGAN.fullmatch(entry.name))
    ]
    if not began:
        raise NoReport("no attempt set up its WSL 2 origin: the runners failed, and no test ran")
    run, number = min(began, key=lambda attempt: (-attempt[0], attempt[1]))
    report = directory / f"windows-origin-report-{run}-{number}"
    if not (report / "nodeids.jsonl").is_file():
        raise NoReport(f"attempt {number} of run attempt {run} began its tests and left no report")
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
