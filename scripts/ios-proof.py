#!/usr/bin/env python3
"""Find the ios.yml run that already proves the full iOS test suite for a release commit.

release.yml's `ios-proof` job runs this script on a publishing run. When it finds a proof, it writes the id of that run
as the output `run_id`, `ios-tests` is skipped, and scripts/release-legs.py lets `publish` accept the skip. When it
finds none, it writes no output, and `ios-tests` runs the suite. A run is a proof only when:

- it is a run of .github/workflows/ios.yml in this repository, for a commit of this repository (not of a fork);
- its event is a push, a run by hand, or the nightly run on main, never a pull request;
- its head commit is exactly the release commit;
- its newest attempt is completed with the conclusion `success`;
- the jobs of that attempt are exactly the jobs of the full suite, and each has the conclusion `success`. The names of
  the UI legs tell the suite: a smoke run has other legs. A leg that was skipped or never made is not a success. After
  "re-run failed jobs", GitHub lists the jobs that passed in an earlier attempt in the newest attempt too.

It fails closed: an API error, a missing field or an unclear answer is no proof, and the exit code stays 0 so that the
suite runs. scripts/check-release-workflow.py keeps JOBS and the full legs of scripts/ios-legs.py equal to ios.yml.

The gh CLI reads GH_TOKEN from the environment. GH_REPO is the repository (owner/name). The script writes to the files
that GITHUB_OUTPUT and GITHUB_STEP_SUMMARY name, when they are set.

Usage: scripts/ios-proof.py COMMIT       look for a proof for COMMIT (a full SHA)
       scripts/ios-proof.py --self-test  check the decision on fake runs
"""

import copy
import importlib.util
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

WORKFLOW = ".github/workflows/ios.yml"
EVENTS = {"push", "workflow_dispatch", "schedule"}
# the names of ios.yml's jobs, without the legs of its `ui` matrix
JOBS = {"core", "core-tests", "unit-phone", "unit-tablet", "lint, archive, coverage", "results", "passed"}
API_TRIES = 3


def full_legs():
    path = Path(__file__).resolve().parent / "ios-legs.py"
    spec = importlib.util.spec_from_file_location("ios_legs", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return set(module.LEGS["full"])


def expected_jobs():
    return JOBS | full_legs()


def run_problems(run, commit, repo):
    """Why RUN itself is no proof for COMMIT, empty when only its jobs are left to check."""
    expected = {
        "path": WORKFLOW,
        "head_sha": commit,
        "status": "completed",
        "conclusion": "success",
    }
    problems = [f"{field} is {run.get(field)}, not {value}" for field, value in expected.items()
                if run.get(field) != value]
    if run.get("event") not in EVENTS:
        problems.append(f"event is {run.get('event')}")
    if run.get("event") == "schedule" and run.get("head_branch") != "main":
        problems.append(f"nightly run of the branch {run.get('head_branch')}, not main")
    for field in ("repository", "head_repository"):
        name = (run.get(field) or {}).get("full_name")
        if name != repo:
            problems.append(f"{field} is {name}, not {repo}")
    for field in ("id", "run_attempt"):
        if type(run.get(field)) is not int:
            problems.append(f"{field} is {run.get(field)}")
    return problems


def job_problems(listing, commit):
    """Why the jobs of a run are not the full suite with each job green."""
    jobs = listing["jobs"]
    if listing["total_count"] != len(jobs):
        return [f"the API listed {len(jobs)} of {listing['total_count']} jobs"]
    names = [job["name"] for job in jobs]
    expected = expected_jobs()
    problems = [f"no job {name}" for name in sorted(expected - set(names))]
    problems += [f"{name} is no job of the full suite" for name in sorted(set(names) - expected)]
    problems += [f"more than one job {name}" for name in sorted(set(names)) if names.count(name) > 1]
    for job in jobs:
        if job.get("status") != "completed" or job.get("conclusion") != "success":
            problems.append(f"{job['name']}: {job.get('conclusion') or job.get('status')}")
        if job.get("head_sha") != commit:
            problems.append(f"{job['name']}: head_sha is {job.get('head_sha')}")
    return problems


def find_proof(commit, repo, api):
    """(run or None, log lines). API maps a path to the parsed answer, or raises."""
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        return None, [f"{commit!r} is no full commit SHA"]
    lines = []
    actions = f"repos/{repo}/actions"
    runs = api(f"{actions}/workflows/{Path(WORKFLOW).name}/runs?head_sha={commit}&per_page=100")["workflow_runs"]
    for run in runs:
        problems = run_problems(run, commit, repo)
        if not problems:
            path = f"{actions}/runs/{run['id']}/attempts/{run['run_attempt']}/jobs?per_page=100"
            problems = job_problems(api(path), commit)
        if not problems:
            return run, lines
        lines.append(f"run {run.get('id')} is no proof: {'; '.join(problems)}")
    return None, lines or [f"no ios run for {commit}"]


def gh_api(path):
    for left in reversed(range(API_TRIES)):
        result = subprocess.run(["gh", "api", path], check=False, capture_output=True, text=True, timeout=60)
        if result.returncode == 0:
            return json.loads(result.stdout)
        if left:
            time.sleep(5)
    raise RuntimeError(f"gh api {path}: {result.stderr.strip()}")


def look(commit, repo, api):
    """(run id or None, log lines, the last one the decision). Never raises: no answer is no proof."""
    try:
        run, lines = find_proof(commit, repo, api)
    # any error at all must run the suite, not stop the release or pass it
    except Exception as error:  # pylint: disable=broad-exception-caught
        run, lines = None, [f"the check failed: {type(error).__name__}: {error}"]
    if run is None:
        return None, lines + [f"No green full iOS run proves {commit}: `ios-tests` runs the full suite."]
    url = f"https://github.com/{repo}/actions/runs/{run['id']}"
    return run["id"], lines + [f"The release reuses the full iOS run {run['id']} (attempt {run['run_attempt']}) of "
                               f"{commit}: {url} . `ios-tests` is skipped."]


def append(variable, text):
    if os.environ.get(variable):
        with open(os.environ[variable], "a", encoding="utf-8") as target:
            target.write(text + "\n")


def self_test():
    commit, repo = "a" * 40, "o/r"
    good_run = {"id": 7, "run_attempt": 13, "path": WORKFLOW, "head_sha": commit, "status": "completed",
                "conclusion": "success", "event": "workflow_dispatch", "repository": {"full_name": repo},
                "head_repository": {"full_name": repo}}

    def listing(names):
        jobs = [{"name": name, "status": "completed", "conclusion": "success", "head_sha": commit}
                for name in sorted(names)]
        return {"total_count": len(jobs), "jobs": jobs}

    good_jobs = listing(expected_jobs())

    def api_of(runs, jobs):
        def api(path):
            if "/workflows/ios.yml/runs?" in path:
                assert f"head_sha={commit}" in path, path
                return {"workflow_runs": runs}
            found = re.fullmatch(r"repos/o/r/actions/runs/(\d+)/attempts/13/jobs\?per_page=100", path)
            assert found, path
            return jobs[int(found.group(1))]
        return api

    def looked(runs, jobs):
        return look(commit, repo, api_of(runs, jobs))

    found, lines = looked([good_run], {7: good_jobs})
    assert found == 7 and "https://github.com/o/r/actions/runs/7 " in lines[-1], lines
    assert looked([{**good_run, "event": "push"}], {7: good_jobs})[0] == 7
    nightly = {**good_run, "event": "schedule", "head_branch": "main"}
    assert looked([nightly], {7: good_jobs})[0] == 7
    for branch in ("ci/x", None):
        assert looked([{**nightly, "head_branch": branch}], {7: good_jobs})[0] is None, branch
    # an older proof stands behind a newer run that is none
    newer = {**good_run, "id": 8, "conclusion": "cancelled"}
    assert looked([newer, good_run], {7: good_jobs})[0] == 7

    refused_runs = [
        {"path": ".github/workflows/ios-release.yml"},
        {"head_sha": "b" * 40},
        {"event": "pull_request"},
        {"event": "pull_request", "head_branch": "main"},
        {"event": "pull_request_target"},
        {"status": "in_progress", "conclusion": None},
        *({"conclusion": conclusion} for conclusion in ("failure", "cancelled", "timed_out", "skipped", "neutral")),
        {"repository": {"full_name": "x/r"}},
        {"head_repository": {"full_name": "fork/r"}},
        {"head_repository": None},
        {"run_attempt": None},
    ]
    for change in refused_runs:
        assert looked([{**good_run, **change}], {7: good_jobs})[0] is None, change
    for field in good_run:
        run = {key: value for key, value in good_run.items() if key != field}
        assert looked([run], {7: good_jobs})[0] is None, field

    # a green smoke run: the conclusion is success, the legs are not the full suite's
    smoke = listing(JOBS | {"ui-smoke-phone", "ui-smoke-tablet"})
    assert looked([good_run], {7: smoke})[0] is None
    assert looked([good_run], {7: listing(expected_jobs() | {"ui-smoke-phone"})})[0] is None
    for name in expected_jobs():
        assert looked([good_run], {7: listing(expected_jobs() - {name})})[0] is None, name
        for conclusion in ("skipped", "cancelled", "failure", "timed_out", None):
            jobs = copy.deepcopy(good_jobs)
            next(job for job in jobs["jobs"] if job["name"] == name)["conclusion"] = conclusion
            assert looked([good_run], {7: jobs})[0] is None, (name, conclusion)
    twice = copy.deepcopy(good_jobs)
    twice["jobs"].append(copy.deepcopy(twice["jobs"][0]))
    twice["total_count"] += 1
    assert looked([good_run], {7: twice})[0] is None
    other_commit = copy.deepcopy(good_jobs)
    other_commit["jobs"][0]["head_sha"] = "b" * 40
    assert looked([good_run], {7: other_commit})[0] is None
    assert looked([good_run], {7: {**good_jobs, "total_count": 101}})[0] is None

    # no answer, or one that makes no sense
    for jobs in ({}, {"jobs": None, "total_count": 0}, {"jobs": good_jobs["jobs"]}, None, []):
        assert looked([good_run], {7: jobs})[0] is None, jobs
    for runs in ([], None, [None]):
        assert looked(runs, {})[0] is None, runs

    def broken(path):
        raise RuntimeError(f"gh api {path}: HTTP 502")
    assert look(commit, repo, broken)[0] is None
    for bad in ("", "main", commit[:9]):
        assert look(bad, repo, api_of([good_run], {7: good_jobs}))[0] is None, bad
    print("ios-proof self-test: ok")


def main(args):
    if args == ["--self-test"]:
        self_test()
        return 0
    if len(args) != 1 or args[0].startswith("-"):
        print(__doc__, file=sys.stderr)
        return 2
    run_id, lines = look(args[0], os.environ.get("GH_REPO", ""), gh_api)
    print("\n".join(lines))
    append("GITHUB_STEP_SUMMARY", lines[-1])
    if run_id is not None:
        append("GITHUB_OUTPUT", f"run_id={run_id}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
