#!/usr/bin/env python3
"""Run the failed jobs of an ios.yml run once more when the only cause is that no runner acquired them.

GitHub's macOS runners are few. A job that waits too long for one ends cancelled, with no step run and the annotation
"The job was not acquired by Runner of type hosted even after multiple attempts". That is a cause of the
infrastructure, not of the tests. .github/workflows/ios-rerun.yml runs this script when an ios run of the first attempt
ends in failure, and the script runs the failed jobs once more (`gh run rerun --failed`) only when:

- the run is its first attempt, so a run gets at most one rerun;
- each job that failed, was cancelled or timed out is one that no runner acquired, or the `passed` gate, which fails
  when a job it needs did not pass. A job that a test or a step failed is never run again;
- no newer ios run of the same branch is in the run's concurrency group: the rerun would join that group and cancel
  the newer run, which already tests a newer commit. ios.yml's group is the ref and the suite, so the nightly run
  shares it only with nightly runs, a pull request's run only with the pull request's runs, and a push with the other
  pushes and the runs by hand (whose suite the API does not tell). The API lists runs by the head branch's name, so a
  pull request's runs are told apart by their head repository and pull request numbers. A fork's numbers are not
  listed, and a list can hold more than one number, so two runs are in different groups only when both lists have
  numbers and no number is in both.

The gh CLI reads GH_TOKEN and GH_REPO (the repository) from the environment.

Usage: scripts/ios-rerun.py RUN_ID            rerun RUN_ID's failed jobs when the rules above permit it
       scripts/ios-rerun.py --dry-run RUN_ID  print the decision on RUN_ID's first attempt as if it were the newest
                                              run, and rerun nothing
       scripts/ios-rerun.py --self-test       check the decision on fake runs
"""

import json
import subprocess
import sys
import urllib.parse

NOT_ACQUIRED = "was not acquired by Runner"
FAILED = {"failure", "cancelled", "timed_out", "startup_failure"}
GATES = {"passed"}
WORKFLOW = "ios.yml"


def decide(run, jobs, annotations, newer_runs):
    """(rerun, reason). annotations maps a job id to its annotation messages; newer_runs are the ids of later runs."""
    if run["run_attempt"] != 1:
        return False, f"attempt {run['run_attempt']}: a run gets one rerun at most"
    if run["conclusion"] != "failure":
        return False, f"the run's conclusion is {run['conclusion']}"
    failed = [job for job in jobs if job["conclusion"] in FAILED]
    not_acquired = [job for job in failed if any(NOT_ACQUIRED in m for m in annotations.get(job["id"], []))]
    others = [job["name"] for job in failed if job not in not_acquired and job["name"].split(" / ")[-1] not in GATES]
    if not not_acquired:
        return False, "no job ended as not acquired by a runner"
    if others:
        return False, f"jobs failed for another cause: {', '.join(sorted(others))}"
    if newer_runs:
        return False, f"a newer run of the branch tests a newer commit: {', '.join(map(str, newer_runs))}"
    return True, f"not acquired by a runner: {', '.join(sorted(job['name'] for job in not_acquired))}"


def gh_api(path):
    result = subprocess.run(["gh", "api", path], check=False, capture_output=True, text=True)
    if result.returncode != 0:
        raise SystemExit(f"gh api {path}: {result.stderr.strip()}")
    return json.loads(result.stdout)


def concurrency(run):
    event = run["event"]
    if event == "pull_request":
        return event, (run.get("head_repository") or {}).get("full_name")
    return event if event == "schedule" else "branch"


def pull_numbers(run):
    return {pull["number"] for pull in run.get("pull_requests") or []}


def same_group(run, other):
    if concurrency(run) != concurrency(other):
        return False
    numbers, other_numbers = pull_numbers(run), pull_numbers(other)
    return not numbers or not other_numbers or bool(numbers & other_numbers)


def newer_runs(run, runs):
    """The ids of the runs of `runs` that started after `run` in its concurrency group."""
    return [
        other["id"]
        for other in runs
        if other["created_at"] > run["created_at"]
        and other["id"] != run["id"]
        and same_group(run, other)
    ]


def runs_path(run):
    """The API path of the ios runs that can share `run`'s concurrency group: of every event, as a push shares it with
    a run by hand."""
    query = urllib.parse.urlencode({"branch": run["head_branch"], "per_page": 20})
    return f"repos/{{owner}}/{{repo}}/actions/workflows/{WORKFLOW}/runs?{query}"


def fetch(run_id, first_attempt):
    """The run (its latest attempt, or its first), the jobs of its first attempt, the annotations of its failed jobs,
    and the ids of newer runs."""
    repo = "repos/{owner}/{repo}"
    run = gh_api(f"{repo}/actions/runs/{run_id}" + ("/attempts/1" if first_attempt else ""))
    jobs = gh_api(f"{repo}/actions/runs/{run_id}/attempts/1/jobs?per_page=100")["jobs"]
    annotations = {
        job["id"]: [a["message"] for a in gh_api(f"{repo}/check-runs/{job['id']}/annotations")]
        for job in jobs
        if job["conclusion"] in FAILED
    }
    runs = gh_api(runs_path(run))["workflow_runs"]
    return run, jobs, annotations, newer_runs(run, runs)


def self_test():
    def job(ident, name, conclusion="success"):
        return {"id": ident, "name": name, "conclusion": conclusion}

    run = {"run_attempt": 1, "conclusion": "failure"}
    jobs = [job(1, "core"), job(2, "unit-tablet", "cancelled"), job(3, "lint", "cancelled"),
            job(4, "passed", "failure"), job(5, "results")]
    message = "The job was not acquired by Runner of type hosted even after multiple attempts"
    annotations = {2: [message], 3: [message]}

    assert decide(run, jobs, annotations, []) == (True, "not acquired by a runner: lint, unit-tablet")
    assert decide({**run, "run_attempt": 2}, jobs, annotations, []) == (
        False, "attempt 2: a run gets one rerun at most")
    assert decide({**run, "conclusion": "cancelled"}, jobs, annotations, []) == (
        False, "the run's conclusion is cancelled")
    assert decide(run, jobs, annotations, [7, 8]) == (
        False, "a newer run of the branch tests a newer commit: 7, 8")

    # a test failure beside the runner that never came: the test must not run again
    failed_test = jobs + [job(6, "ui-smoke-phone", "failure")]
    assert decide(run, failed_test, {**annotations, 6: ["Process completed with exit code 65."]}, []) == (
        False, "jobs failed for another cause: ui-smoke-phone")
    # a job cancelled after it started (its runner's lease lost) is not this cause
    assert decide(run, jobs, {2: [message], 3: ["The operation was canceled."]}, []) == (
        False, "jobs failed for another cause: lint")
    assert decide(run, jobs, {}, []) == (False, "no job ended as not acquired by a runner")
    # a timeout is not this cause either
    assert decide(run, [job(2, "unit-tablet", "timed_out"), job(4, "passed", "failure")], {}, []) == (
        False, "no job ended as not acquired by a runner")
    # the gate of a called workflow is named "<caller job> / passed"
    called = [job(2, "ios-tests / unit-tablet", "cancelled"), job(4, "ios-tests / passed", "failure")]
    assert decide(run, called, {2: [message]}, []) == (True, "not acquired by a runner: ios-tests / unit-tablet")

    def at(ident, event, minute, repo="o/r", pulls=()):
        return {"id": ident, "event": event, "created_at": f"2026-12-02T10:{minute:02}:00Z",
                "head_repository": {"full_name": repo}, "pull_requests": [{"number": n} for n in pulls]}

    # a run by hand after the push shares its concurrency group, so it stops the rerun too
    push = at(10, "push", 0)
    assert newer_runs(push, [at(12, "workflow_dispatch", 5), push, at(9, "push", 0) | {"created_at": "2026-12-02T09:00:00Z"}]) == [12]
    assert newer_runs(push, [at(13, "push", 7)]) == [13]
    # a pull request's run and the nightly run are in groups of their own: they do not stop the push's rerun
    assert newer_runs(push, [at(14, "pull_request", 1), at(15, "schedule", 2)]) == []
    nightly = at(20, "schedule", 0)
    assert newer_runs(nightly, [at(21, "push", 5), at(22, "workflow_dispatch", 6)]) == []
    assert newer_runs(nightly, [at(23, "schedule", 7)]) == [23]
    pull = at(30, "pull_request", 0)
    assert newer_runs(pull, [at(31, "push", 1)]) == []
    assert newer_runs(pull, [at(32, "pull_request", 2)]) == [32]
    # another pull request with a head branch of the same name, from a fork or from this repository
    assert newer_runs(pull, [at(33, "pull_request", 3, repo="fork/r")]) == []
    numbered = at(40, "pull_request", 0, pulls=[5])
    assert newer_runs(numbered, [at(41, "pull_request", 1, pulls=[6])]) == []
    assert newer_runs(numbered, [at(42, "pull_request", 2, pulls=[5])]) == [42]
    # a list with an unknown or a further number can be the same group
    assert newer_runs(numbered, [at(43, "pull_request", 3, pulls=[5, 6])]) == [43]
    assert newer_runs(at(44, "pull_request", 0, pulls=[5, 6]), [at(45, "pull_request", 1, pulls=[5])]) == [45]
    assert newer_runs(at(46, "pull_request", 0), [at(47, "pull_request", 1, pulls=[5])]) == [47]
    assert newer_runs(numbered, [at(48, "pull_request", 3)]) == [48]

    # the runs of every event of the branch, not only the run's own event
    path = runs_path({"head_branch": "main", "event": "push"})
    assert path == "repos/{owner}/{repo}/actions/workflows/ios.yml/runs?branch=main&per_page=20", path
    print("ios-rerun self-test: ok")


def main(args):
    if args == ["--self-test"]:
        self_test()
        return 0
    dry_run = args[:1] == ["--dry-run"]
    args = args[1:] if dry_run else args
    if len(args) != 1 or not args[0].isdigit():
        print(__doc__, file=sys.stderr)
        return 2
    run, jobs, annotations, newer = fetch(args[0], first_attempt=dry_run)
    if dry_run:
        newer = []
    rerun, reason = decide(run, jobs, annotations, newer)
    print(f"run {args[0]}: {'rerun' if rerun else 'no rerun'}: {reason}")
    if rerun and not dry_run:
        subprocess.run(["gh", "run", "rerun", args[0], "--failed"], check=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
