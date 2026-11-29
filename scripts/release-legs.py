#!/usr/bin/env python3
"""Refuse to publish when one leg of a matrix job in .github/workflows/release.yml did not pass.

GitHub gives `publish` one result per job, not per matrix leg, and that result can be `success` while a leg was
cancelled: on v0.2.10 `macos-verify (arm64)` got no runner and was cancelled, yet `publish` ran. So each matrix leg
that `publish` needs writes its own output under a per-leg name, and only a leg that ran to its end writes it. A job
that calls a workflow with matrices (`ios-tests`, which calls ios.yml) gets one output from that workflow's final
job, which writes `true` only when each job and leg of it passed (scripts/ios-legs.py): GATES names it. The first
step of `publish` runs this script over `toJSON(needs)`: for each job in LEGS that ran (not skipped), each of its
legs' outputs must be set, and for each job in GATES that ran, its output must be `true`. A skipped job has nothing
to check: `publish`'s condition accepts a skipped job only on a rehearsal of some platforms (a dry run and a
rehearsal skip `ios-tests`). scripts/check-release-workflow.py keeps LEGS equal to the workflow's matrices and GATES
equal to the jobs that call a workflow.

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
}

# job that calls a workflow -> the output that workflow sets to `true` only when every job and leg of it passed
GATES = {
    "ios-tests": "passed",
}


def check_gates(needs):
    problems = []
    for job, output in GATES.items():
        if job not in needs:
            problems.append(f"{job}: not in publish's needs")
            continue
        result = needs[job].get("result")
        if result == "skipped":
            continue
        if result != "success":
            problems.append(f"{job}: {result}")
        if (needs[job].get("outputs") or {}).get(output) != "true":
            problems.append(f"{job}: {output} is not true, so a job or leg of the workflow it calls did not pass")
    return problems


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
    return problems + check_gates(needs)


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
                          "outputs": {"passed": "true"}},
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

    # a job or leg of the called ios.yml did not pass, with ios-tests' result still success
    for outputs in ({}, {"passed": ""}, {"passed": "false"}, {"ui_phone": "true"}):
        needs = passed()
        needs["ios-tests"]["outputs"] = outputs
        assert check(needs) == [
            "ios-tests: passed is not true, so a job or leg of the workflow it calls did not pass"], check(needs)

    needs = passed()
    needs["ios-tests"] = {"result": "failure", "outputs": {}}
    assert check(needs) == [
        "ios-tests: failure",
        "ios-tests: passed is not true, so a job or leg of the workflow it calls did not pass",
    ], check(needs)

    needs = passed()
    needs["ios-tests"] = {"result": "skipped", "outputs": {}}
    assert check(needs) == [], check(needs)

    needs = passed()
    del needs["ios-tests"]
    assert check(needs) == ["ios-tests: not in publish's needs"], check(needs)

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
    print("every matrix leg passed: " + ", ".join(f"{job} ({', '.join(legs)})" for job, legs in LEGS.items())
          + "; every job and leg of " + ", ".join(GATES) + " passed")


if __name__ == "__main__":
    main()
