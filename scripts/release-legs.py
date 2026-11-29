#!/usr/bin/env python3
"""Refuse to publish when one leg of a matrix job in .github/workflows/release.yml did not pass.

GitHub gives `publish` one result per job, not per matrix leg, and that result can be `success` while a leg was
cancelled: on v0.2.10 `macos-verify (arm64)` got no runner and was cancelled, yet `publish` ran. So each matrix leg
that `publish` needs writes its own output under a per-leg name, and only a leg that ran to its end writes it. The
legs of the iOS UI suite (`ui` in ios.yml, which `ios-tests` calls) come through that workflow's outputs. The
first step of `publish` runs this script over `toJSON(needs)`: for each job in LEGS that ran (not skipped), each of
its legs' outputs must be set. A skipped job has no legs to check: `publish`'s condition accepts a skipped job only on
a rehearsal of some platforms. scripts/check-release-workflow.py keeps LEGS equal to the workflow's matrices.

It reads NEEDS (the `needs` context as JSON) from the environment.

Usage: scripts/release-legs.py              check NEEDS
       scripts/release-legs.py --self-test  check the gate on fake `needs` contexts
"""

import json
import os
import sys

# job -> {matrix leg: the output only that leg writes when it passed}
LEGS = {
    "linux": {"x86_64": "manifest_x86_64", "aarch64": "manifest_aarch64"},
    "macos-build": {"x86_64": "manifest_x86_64", "arm64": "manifest_arm64"},
    "macos-verify": {"x86_64": "verified_x86_64", "arm64": "verified_arm64"},
    # ios.yml's `ui` matrix (the full suite), through that workflow's outputs
    "ios-tests": {"ui-phone": "ui_phone", "ui-tablet-1": "ui_tablet_1", "ui-tablet-2": "ui_tablet_2"},
}


def check(needs):
    """The list of legs that did not pass, empty when every leg of every job that ran passed."""
    problems = []
    for job, legs in LEGS.items():
        if job not in needs:
            problems.append(f"{job}: not in publish's needs")
            continue
        result = needs[job].get("result")
        if result == "skipped":
            continue
        if result != "success":
            problems.append(f"{job}: {result}")
        outputs = needs[job].get("outputs") or {}
        for arch, output in legs.items():
            if not outputs.get(output):
                problems.append(f"{job} ({arch}): no {output}, so this leg did not pass")
    return problems


def self_test():
    def passed():
        return {
            "version": {"result": "success", "outputs": {"publishing": "true"}},
            "linux": {"result": "success",
                      "outputs": {"manifest_x86_64": '{"id":1}', "manifest_aarch64": '{"id":2}'}},
            "macos-build": {"result": "success",
                            "outputs": {"manifest_x86_64": '{"id":3}', "manifest_arm64": '{"id":4}'}},
            "macos-verify": {"result": "success",
                             "outputs": {"verified_x86_64": "true", "verified_arm64": "true"}},
            "ios-tests": {"result": "success",
                          "outputs": {"ui_phone": "true", "ui_tablet_1": "true", "ui_tablet_2": "true"}},
        }

    assert check(passed()) == [], check(passed())

    # v0.2.10: the arm64 leg was cancelled with no runner, and the job's result still read success
    needs = passed()
    del needs["macos-verify"]["outputs"]["verified_arm64"]
    assert check(needs) == ["macos-verify (arm64): no verified_arm64, so this leg did not pass"], check(needs)

    needs = passed()
    needs["macos-verify"]["outputs"]["verified_x86_64"] = ""
    assert check(needs) == ["macos-verify (x86_64): no verified_x86_64, so this leg did not pass"], check(needs)

    needs = passed()
    needs["linux"]["outputs"].pop("manifest_aarch64")
    assert check(needs) == ["linux (aarch64): no manifest_aarch64, so this leg did not pass"], check(needs)

    # the same with a UI shard of the called ios.yml
    needs = passed()
    del needs["ios-tests"]["outputs"]["ui_tablet_2"]
    assert check(needs) == ["ios-tests (ui-tablet-2): no ui_tablet_2, so this leg did not pass"], check(needs)

    for result in ("cancelled", "failure"):
        needs = passed()
        needs["macos-verify"] = {"result": result, "outputs": {}}
        assert check(needs) == [
            f"macos-verify: {result}",
            "macos-verify (x86_64): no verified_x86_64, so this leg did not pass",
            "macos-verify (arm64): no verified_arm64, so this leg did not pass",
        ], check(needs)

    # a rehearsal of other platforms skips the job and all its legs
    needs = passed()
    needs["macos-verify"] = {"result": "skipped", "outputs": {}}
    assert check(needs) == [], check(needs)

    needs = passed()
    del needs["linux"]
    assert check(needs) == ["linux: not in publish's needs"], check(needs)
    print("release-legs self-test: ok")


def main():
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return
    if sys.argv[1:]:
        sys.exit("usage: scripts/release-legs.py [--self-test]")
    problems = check(json.loads(os.environ["NEEDS"]))
    for problem in problems:
        print(f"::error::{problem}", file=sys.stderr)
    if problems:
        sys.exit(1)
    print("every matrix leg passed: " + ", ".join(f"{job} ({', '.join(legs)})" for job, legs in LEGS.items()))


if __name__ == "__main__":
    main()
