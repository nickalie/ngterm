#!/usr/bin/env python3
"""Refuse to publish when one leg of a matrix job in .github/workflows/release.yml did not pass.

GitHub gives `publish` one result per job, not per matrix leg, and that result can be `success` while a leg was
cancelled: on v0.2.10 `macos-verify (arm64)` got no runner and was cancelled, yet `publish` ran. So each matrix leg
that `publish` needs writes its own output under a per-leg name, and only a leg that ran to its end writes it. A job
that calls a workflow with matrices (`ios-tests`, which calls ios.yml) gets one output from that workflow's final
job, which writes `true` only when each job and leg of it passed (scripts/ios-legs.py): GATES names it. The first
step of `publish` runs this script over `toJSON(needs)`: for each job in LEGS that ran (not skipped), each of its
legs' outputs must be set, and for each job in GATES that ran, its output must be `true`. A skipped job has nothing
to check on a rehearsal, which builds some platforms and skips `ios-tests`. On a publishing run no job may be skipped,
with one exception: a job in PROOFS, when the job that PROOFS names for it passed and gave the id of the workflow run
that proves the same (scripts/ios-proof.py). scripts/check-release-workflow.py keeps LEGS equal to the workflow's
matrices, GATES equal to the jobs that call a workflow, and PROOFS equal to the jobs that a proof can skip.

It reads NEEDS (the `needs` context as JSON) from the environment.

Usage: scripts/release-legs.py              check NEEDS
       scripts/release-legs.py --self-test  check the gate on fake `needs` contexts
"""

import json
import os
import re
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

# job that a publishing run may skip -> (the job that looks for its proof, the output with the id of the proving run)
PROOFS = {
    "ios-tests": ("ios-proof", "run_id"),
}


def proof(needs, job):
    """The id of the workflow run that stands for the skipped JOB, or None."""
    finder, output = PROOFS[job]
    need = needs.get(finder) or {}
    run_id = str((need.get("outputs") or {}).get(output) or "")
    return run_id if need.get("result") == "success" and re.fullmatch(r"[1-9][0-9]*", run_id) else None


def check_skipped(needs):
    """The jobs that a publishing run skipped without a proof."""
    # only a run that says it does not publish may skip a job freely
    if ((needs.get("version") or {}).get("outputs") or {}).get("publishing") == "false":
        return []
    problems = []
    for job, need in needs.items():
        if need.get("result") != "skipped":
            continue
        if job not in PROOFS:
            problems.append(f"{job}: skipped on a publishing run")
        elif proof(needs, job) is None:
            problems.append(f"{job}: skipped on a publishing run, and {PROOFS[job][0]} names no run that proves it")
    return problems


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
    return problems + check_gates(needs) + check_skipped(needs)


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
            "ios-proof": {"result": "success", "outputs": {}},
            "ios-tests": {"result": "success",
                          "outputs": {"passed": "true"}},
        }

    def rehearsed():
        needs = passed()
        needs["version"]["outputs"]["publishing"] = "false"
        needs["ios-proof"] = {"result": "skipped", "outputs": {}}
        needs["ios-tests"] = {"result": "skipped", "outputs": {}}
        return needs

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

    # a skipped suite passes a publishing run only with the run that proves it
    def reused(result, outputs):
        needs = passed()
        needs["ios-proof"] = {"result": result, "outputs": outputs}
        needs["ios-tests"] = {"result": "skipped", "outputs": {}}
        return needs
    assert check(reused("success", {"run_id": "51052901695"})) == []
    unproved = ["ios-tests: skipped on a publishing run, and ios-proof names no run that proves it"]
    for result, outputs in (("success", {}), ("success", None), ("success", {"run_id": ""}),
                            ("success", {"run_id": "null"}), ("success", {"run_id": "0"}),
                            ("failure", {"run_id": "7"}), ("cancelled", {"run_id": "7"})):
        assert check(reused(result, outputs)) == unproved, (result, outputs)
    needs = reused("success", {"run_id": "7"})
    del needs["ios-proof"]
    assert check(needs) == unproved, check(needs)
    # a proof does not excuse a suite that ran and did not pass, or another skipped job
    for result in ("failure", "cancelled"):
        needs = reused("success", {"run_id": "7"})
        needs["ios-tests"]["result"] = result
        assert f"ios-tests: {result}" in check(needs), check(needs)
    needs = reused("success", {"run_id": "7"})
    needs["macos-verify"] = {"result": "skipped", "outputs": {}}
    assert check(needs) == ["macos-verify: skipped on a publishing run"], check(needs)
    # a run that does not say what it is counts as publishing
    needs = rehearsed()
    needs["version"]["outputs"] = {}
    assert "ios-proof: skipped on a publishing run" in check(needs), check(needs)

    assert check(rehearsed()) == [], check(rehearsed())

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
    needs = rehearsed()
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
    needs = json.loads(os.environ["NEEDS"])
    problems = check(needs)
    for problem in problems:
        print(f"::error::{problem}", file=sys.stderr)
    if problems:
        sys.exit(1)
    ran = [f"{job} ({', '.join(legs)})" for job, legs in LEGS.items() if needs[job]["result"] != "skipped"]
    print("every matrix leg passed: " + ", ".join(ran))
    for job in GATES:
        if needs[job]["result"] != "skipped":
            print(f"{job}: every job and leg passed")
        elif job in PROOFS and proof(needs, job):
            print(f"{job}: skipped, workflow run {proof(needs, job)} proves the same commit")


if __name__ == "__main__":
    main()
