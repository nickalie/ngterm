#!/usr/bin/env python3
"""Pass .github/workflows/ios.yml only when each of its jobs and each leg of its `ui` matrix passed.

GitHub gives a job one result for all its matrix legs, and that result can be `success` while a leg was cancelled
(release-legs.py tells of v0.2.10). So each `ui` leg writes its own `passed_<leg>` output when it ran to its end, and
the `passed` job of ios.yml runs this script over `toJSON(needs)`: each job it needs must have the result `success`,
and each leg of the suite that ran must have written its output. Only then does `passed` write the output that
ios.yml gives its callers, which release.yml's publish checks (scripts/release-legs.py).
scripts/check-release-workflow.py keeps LEGS equal to the `ui` matrix of each suite.

It reads NEEDS (the `needs` context as JSON) and SUITE (full or smoke) from the environment.

Usage: scripts/ios-legs.py              check NEEDS for SUITE
       scripts/ios-legs.py --self-test  check the gate on fake `needs` contexts
"""

import json
import os
import sys

MATRIX_JOB = "ui"

# suite -> {leg of the `ui` matrix: the output only that leg writes when it passed}
LEGS = {
    "full": {"ui-phone": "passed_ui_phone", "ui-tablet-1": "passed_ui_tablet_1",
             "ui-tablet-2": "passed_ui_tablet_2"},
    "smoke": {"ui-smoke-phone": "passed_ui_smoke_phone", "ui-smoke-tablet": "passed_ui_smoke_tablet"},
}


def check(needs, suite):
    """The list of jobs and legs that did not pass, empty when all passed."""
    if suite not in LEGS:
        return [f"unknown suite {suite!r}"]
    problems = [f"{job}: {need.get('result')}" for job, need in needs.items() if need.get("result") != "success"]
    if MATRIX_JOB not in needs:
        return problems + [f"{MATRIX_JOB}: not in the gate's needs"]
    outputs = needs[MATRIX_JOB].get("outputs") or {}
    for leg, output in LEGS[suite].items():
        if outputs.get(output) != "true":
            problems.append(f"{MATRIX_JOB} ({leg}): no {output}, so this leg did not pass")
    return problems


def self_test():
    def passed(suite):
        return {
            "core": {"result": "success", "outputs": {}},
            "core-tests": {"result": "success", "outputs": {}},
            "lint": {"result": "success", "outputs": {}},
            "unit-phone": {"result": "success", "outputs": {}},
            "unit-tablet": {"result": "success", "outputs": {}},
            "coverage": {"result": "success", "outputs": {}},
            MATRIX_JOB: {"result": "success", "outputs": {output: "true" for output in LEGS[suite].values()}},
            "archive": {"result": "success", "outputs": {}},
        }

    for suite in LEGS:
        assert check(passed(suite), suite) == [], check(passed(suite), suite)

    # a cancelled leg with the job's result still success, as on v0.2.10
    needs = passed("full")
    del needs[MATRIX_JOB]["outputs"]["passed_ui_tablet_2"]
    assert check(needs, "full") == ["ui (ui-tablet-2): no passed_ui_tablet_2, so this leg did not pass"], \
        check(needs, "full")

    needs = passed("smoke")
    needs[MATRIX_JOB]["outputs"]["passed_ui_smoke_phone"] = ""
    assert check(needs, "smoke") == ["ui (ui-smoke-phone): no passed_ui_smoke_phone, so this leg did not pass"], \
        check(needs, "smoke")

    # the smoke legs do not pass the full suite
    assert check(passed("smoke"), "full") == [
        f"ui ({leg}): no {output}, so this leg did not pass" for leg, output in LEGS["full"].items()
    ], check(passed("smoke"), "full")

    for result in ("cancelled", "failure", "skipped"):
        needs = passed("full")
        needs["lint"]["result"] = result
        assert check(needs, "full") == [f"lint: {result}"], check(needs, "full")

    needs = passed("full")
    del needs[MATRIX_JOB]
    assert check(needs, "full") == ["ui: not in the gate's needs"], check(needs, "full")

    assert check(passed("full"), "") == ["unknown suite ''"], check(passed("full"), "")
    print("ios-legs self-test: ok")


def main():
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return
    if sys.argv[1:]:
        sys.exit("usage: scripts/ios-legs.py [--self-test]")
    suite = os.environ["SUITE"]
    problems = check(json.loads(os.environ["NEEDS"]), suite)
    for problem in problems:
        print(f"::error::{problem}", file=sys.stderr)
    if problems:
        sys.exit(1)
    print(f"every job and every {suite} leg passed: {', '.join(LEGS[suite])}")


if __name__ == "__main__":
    main()
