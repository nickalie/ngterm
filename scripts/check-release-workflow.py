#!/usr/bin/env python3
"""Check the structural invariants .github/workflows/release.yml keeps around its keys (docs/release-signing.md;
docs/plans/completed/20261105-release-signing.md, Overview and Task 9). Each check reads the parsed workflow, not its
text, so a line can't slip from one job to another:

- builders: a job that builds (cargo, Gradle, Xcode, a packaging or staging script, a build cache) uses no
  environment, so no build step and no `build.rs` ever runs where a secret is;
- the gate: `approve` runs in the `release-gate` environment, which admits only a `v*` tag and has no reviewer
  (scripts/setup-release-protection.sh; `--reviewer` puts an approval back there);
- signers: a job that names the `release` environment needs `approve`, and its condition is a plain conjunction
  with `approve` succeeding; or, only when its environment is exactly `signed_run == 'true' && 'release' || ''` (so an
  unsigned run gets none), with `approve` skipped on an unsigned run (the shape `macos-sign` and `android-sign` use).
  It restores no cache (the cache actions, or a `setup-*` action's cache) and builds nothing;
- features: a job selects no cargo feature by hand (`--features`, `-F`, `--all-features`), so a shipped build never has
  `e2e-feed`, which takes releases from a local feed (scripts/package-release.sh refuses a stage that has it);
- secrets: none at workflow or job level (`secrets.X` in any case, `secrets['X']`, `toJSON(secrets)`, a job's
  `secrets:`), only in a step's `env:`;
- permissions: read-only at the workflow level; only `publish` widens them (and `windows-sign` and `play-upload`,
  which other plans add), and `linux` adds package and attestation reads (its WPE prefix from GHCR, provenance-checked),
  each to exactly its listed scopes;
- publishing only: a step that writes a GitHub release (`gh release`, `gh api .../releases`, a release action,
  `release-artifacts.py web-engine-publish`) or attests, and every channel or store job (`aur`, `homebrew`, `winget`, `play-upload`), has `publishing == 'true'`
  as a top-level conjunct of its own condition or its job's, so no `||` lets a rehearsal or a dry run through;
- the release: `publish` passes every platform's manifest (Linux both arches, Windows, macOS, iOS, Android) and
  `SHA256SUMS` to its download ids and digest check, every platform's to its asset list, and its `gh release upload`
  sends the assets, `SHA256SUMS` and the signature. Linux marks its runtime with `--web-engine` in the manifest.
  Both Linux manifests go to the `web-engine-publish` step, which comes before the step that takes the app release
  out of draft, so no published app pins a runtime not yet hosted;
- matrix legs: `publish` needs every matrix job, and its first step after the checkout runs
  scripts/release-legs.py over `toJSON(needs)`. The script's LEGS names each matrix job with exactly its legs, and
  each leg's output is one the job declares. A job that calls a local workflow (`ios-tests`, ios.yml) is in GATES
  and in publish's needs: the called workflow's output that GATES names comes from the step output of the same name
  in a final job that needs every other job (but those that run always, which only gather artifacts). That job first
  runs scripts/ios-legs.py over its `toJSON(needs)` and the suite the matrix selects, and that script's MATRIX_JOB
  is the called workflow's one matrix job, with exactly the script's legs in each suite, each with its own output;
- reused proof: `ios-tests` may be skipped on a publishing run only for the run that `ios-proof` names. release-legs.py's
  PROOFS names that pair, `publish` needs both, and the conditions of the three jobs are exactly the ones below.
  `ios-proof` first runs scripts/ios-proof.py on the release commit, and its output is that step's. A step of it that
  fails or hangs leaves the job green, so `ios-tests` decides and `publish` does not stop. The jobs which
  that script expects of a full run are exactly ios.yml's, with the full legs, and the UI legs carry their own names.

What it guards against: an honest edit that breaks one of these, caught by the lint CI. It doesn't parse the shell a
job runs, so that a signing job never starts a program it downloaded is left to review (user, 2026-11-07); and
whoever can change release.yml can change this file too, so it is no defense against a hostile committer.

Usage: scripts/check-release-workflow.py [WORKFLOW]   check it (default .github/workflows/release.yml)
       scripts/check-release-workflow.py --self-test  check the real workflow, and that each check catches a broken
                                                      copy of it
"""

import copy
import importlib.util
import json
import re
import sys
from pathlib import Path

try:
    import yaml
except ImportError:
    sys.exit("check-release-workflow.py: needs PyYAML (python3-yaml)")

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github/workflows/release.yml"

BUILDS = re.compile(
    r"\bcargo\b|build-android\.sh|gradlew|build-ios\.sh|xcodebuild|package-release\.sh|stage\.sh|build-msi\.sh"
    r"|build-ghostty-vt\.sh|build-release-wpe\.sh"
)
# `-F` can carry its value (`-Fname`); cargo takes it after any other option
FEATURES = re.compile(r"\bcargo\b[^\n;|&]*\s(?:--features|--all-features|-F)")
CACHE_ACTIONS = ("actions/cache", "Swatinem/rust-cache", "gradle/actions/setup-gradle")
RELEASE_ACTIONS = ("actions/attest", "softprops/action-gh-release", "ncipollo/release-action")
# GitHub resolves context names regardless of case
SECRETS = re.compile(r"\bsecrets\b", re.IGNORECASE)
PERMISSIONS = {
    "publish": {"contents": "write", "id-token": "write", "attestations": "write"},
    "windows-sign": {"contents": "read", "actions": "read"},
    # ios.yml's lint reads the newest green ios run on a push (it skips that for the release)
    "ios-tests": {"contents": "read", "actions": "read"},
    # it reads the runs of ios.yml and their jobs
    "ios-proof": {"contents": "read", "actions": "read"},
    "play-upload": {"contents": "read", "id-token": "write"},
    "linux": {"contents": "read", "packages": "read", "attestations": "read"},
}
CHANNELS = ("aur", "homebrew", "winget", "play-upload")
PLATFORMS = ("LINUX_X86_64", "LINUX_AARCH64", "WINDOWS", "MACOS", "IOS", "ANDROID")
PUBLISHING = "needs.version.outputs.publishing == 'true'"
APPROVED = "needs.approve.result == 'success'"
# the environment of a signer that may also run unsigned: only a signed run reaches `release`
SIGNED_ONLY = "needs.version.outputs.signed_run == 'true' && 'release' || ''"
APPROVED_OR_DRY = (
    "(needs.approve.result == 'success' || (needs.version.outputs.signed_run != 'true' "
    "&& needs.approve.result == 'skipped'))"
)

# the one way past the full iOS suite on a publishing run: a run that `ios-proof` accepted
RELEASE_COMMIT = "${{ needs.version.outputs.commit }}"
UNPROVED = f"!cancelled() && {PUBLISHING} && !(needs.ios-proof.result == 'success' && needs.ios-proof.outputs.run_id != '')"
NONE_SKIPPED = (
    "(needs.version.outputs.publishing != 'true' || !contains(needs.*.result, 'skipped') "
    "|| (needs.ios-tests.result == 'skipped' && needs.ios-proof.outputs.run_id != ''))"
)
SIGNED = "needs.version.outputs.signed_run == 'true'"
PUBLISH_PARTS = {
    "!cancelled()", APPROVED, "needs.checksums.result == 'success'", "!contains(needs.*.result, 'failure')",
    "!contains(needs.*.result, 'cancelled')", NONE_SKIPPED,
}


def steps(job):
    return job.get("steps") or []


def runs(job):
    """A job's run blocks, with each command continued over lines (a trailing backslash) read as one line."""
    return re.sub(r"\\\n", " ", "\n".join(step.get("run", "") for step in steps(job)))


def environment(job):
    """A job's environment, lowercased: GitHub matches environment names regardless of case."""
    env = job.get("environment")
    if isinstance(env, dict):
        env = env.get("name", "")
    return str(env or "").lower()


def restores_cache(step):
    action = step.get("uses", "")
    if action.startswith(CACHE_ACTIONS):
        return True
    cache = (step.get("with") or {}).get("cache")
    if action.startswith("actions/setup-go"):
        return cache not in (False, "false")
    return action.startswith("actions/setup-") and cache not in (None, False, "", "false")


def condition(text):
    """An `if:` without its `${{ }}` and with its whitespace collapsed."""
    text = " ".join(str(text or "").split())
    if text.startswith("${{") and text.endswith("}}"):
        text = text[3:-2].strip()
    return text


def conjuncts(text):
    """The top-level `&&` parts of a condition, or None when a top-level `||` makes it no plain conjunction."""
    parts, depth, start, i, quoted = [], 0, 0, 0, False
    while i < len(text):
        c = text[i]
        if c == "'":
            quoted = not quoted
        elif not quoted and c == "(":
            depth += 1
        elif not quoted and c == ")":
            depth -= 1
        elif not quoted and depth == 0 and text.startswith("||", i):
            return None
        elif not quoted and depth == 0 and text.startswith("&&", i):
            parts.append(text[start:i].strip())
            start = i + 2
            i += 1
        i += 1
    parts.append(text[start:].strip())
    return [part for part in parts if part]


def guarded(text):
    parts = conjuncts(condition(text))
    return parts is not None and PUBLISHING in parts


def writes_release(step):
    """Whether STEP writes a GitHub release or attests: a `gh` command with a `release` or (with a `/releases` path)
    `api` word after any options and their values, a command continued over lines read as one; or a release or
    attestation action."""
    command = re.sub(r"\\\n", " ", step.get("run", ""))
    return (
        bool(re.search(r"\bgh\b[^\n;|&]*\srelease\b", command))
        or bool(re.search(r"\bgh\b[^\n;|&]*\sapi\b[^\n]*/releases", command))
        or "release-artifacts.py web-engine-publish" in command
        or step.get("uses", "").startswith(RELEASE_ACTIONS)
    )


def check_job(name, job):
    problems = []
    env = environment(job)
    builds = bool(BUILDS.search(runs(job))) or any(restores_cache(step) for step in steps(job))
    if builds and env:
        problems.append(f"{name}: builds, yet uses an environment ({env})")
    if FEATURES.search(runs(job)):
        problems.append(f"{name}: selects cargo features, so it could ship the e2e suite's update feed")
    if any(SECRETS.search(str(value)) for value in (job.get("env") or {}).values()):
        problems.append(f"{name}: references a secret at job level")
    if "secrets" in job:
        problems.append(f"{name}: passes secrets at job level")
    if "'release'" in env or env == "release":
        needs = job.get("needs") or []
        needs = [needs] if isinstance(needs, str) else needs
        if "approve" not in needs:
            problems.append(f"{name}: uses release without needing approve")
        # a skipped approve is safe only where an unsigned run gets no environment at all
        accepted = {APPROVED, APPROVED_OR_DRY} if condition(env) == SIGNED_ONLY else {APPROVED}
        parts = conjuncts(condition(job.get("if")))
        if parts is None or not (accepted & set(parts)):
            problems.append(f"{name}: uses release without a condition that requires approve (or a skipped approve "
                            "on an unsigned run only)")
        if any(restores_cache(step) for step in steps(job)):
            problems.append(f"{name}: uses release and restores a cache")
    if "permissions" in job:
        allowed = PERMISSIONS.get(name)
        if allowed is None:
            problems.append(f"{name}: widens permissions")
        elif job["permissions"] != allowed:
            problems.append(f"{name}: permissions {job['permissions']} aren't {allowed}")
    if name in CHANNELS and not guarded(job.get("if")):
        problems.append(f"{name}: a channel job that doesn't run only when publishing")
    for step in steps(job):
        if writes_release(step) and not (guarded(step.get("if")) or guarded(job.get("if"))):
            problems.append(f"{name}: step '{step.get('name', step.get('uses'))}' writes the release or attests "
                            "without being publishing-only")
    return problems


def check_publish(publish):
    problems = []
    env = publish.get("env") or {}
    lines = runs(publish).splitlines()
    for manifest in (*PLATFORMS, "SUMS"):
        if manifest not in env:
            problems.append(f"publish: no {manifest} manifest")
    for verb in ("ids", "check"):
        line = next((line for line in lines if f"release-artifacts.py {verb}" in line), "")
        missing = [m for m in (*PLATFORMS, "SUMS") if f"${m}" not in line]
        if missing:
            problems.append(f"publish: `release-artifacts.py {verb}` leaves out {', '.join(missing)}")
    assets = next((line for line in lines if "release-artifacts.py assets" in line), "")
    missing = [m for m in PLATFORMS if f"${m}" not in assets]
    if missing:
        problems.append(f"publish: the release asset list leaves out {', '.join(missing)}")
    upload = next((line for line in lines if "gh release upload" in line), "")
    if not upload:
        problems.append("publish: no `gh release upload`")
    else:
        arguments = upload.split()
        if '"${assets[@]}"' not in arguments:
            problems.append("publish: the upload doesn't send the release assets")
        if "SHA256SUMS" not in arguments:
            problems.append("publish: the upload doesn't send SHA256SUMS")
        if '"${signature[@]}"' not in arguments and "SHA256SUMS.minisig" not in arguments:
            problems.append("publish: the upload doesn't send SHA256SUMS.minisig")
    problems += check_web_engine_step(publish)
    return problems


def check_web_engine_step(publish):
    """The runtimes go up from both Linux manifests, before the app release leaves draft."""
    order = [step.get("run", "") for step in steps(publish)]
    engine = next((i for i, run in enumerate(order) if "release-artifacts.py web-engine-publish" in run), None)
    if engine is None:
        return ["publish: no `release-artifacts.py web-engine-publish` step"]
    problems = []
    missing = [m for m in ("LINUX_X86_64", "LINUX_AARCH64") if f"${m}" not in order[engine]]
    if missing:
        problems.append(f"publish: `web-engine-publish` leaves out {', '.join(missing)}")
    undraft = next((i for i, run in enumerate(order) if "--draft=false" in run), None)
    if undraft is None:
        problems.append("publish: no step takes the app release out of draft")
    elif undraft < engine:
        problems.append("publish: the app release leaves draft before `web-engine-publish`")
    return problems


def check_linux_web_engine(linux):
    """The Linux manifest distinguishes the runtime from the app's release assets."""
    manifest = next((line for line in runs(linux).splitlines() if "release-artifacts.py manifest" in line), "")
    if '--web-engine "$WEB_ENGINE_ARCHIVE"' not in manifest:
        return ['linux: the manifest must mark its runtime with --web-engine "$WEB_ENGINE_ARCHIVE"']
    return []


def load_script(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / "scripts" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def release_legs():
    return load_script("release-legs").LEGS


def release_gates():
    return load_script("release-legs").GATES


def release_proofs():
    return load_script("release-legs").PROOFS


def proof_jobs():
    return load_script("ios-proof").expected_jobs()


def ios_legs():
    module = load_script("ios-legs")
    return module.MATRIX_JOB, module.LEGS


def matrix_lists(matrix):
    """A matrix's include lists: the list itself, or each JSON list of an include that is an expression (ios.yml's
    full suite, then its smoke suite)."""
    include = matrix.get("include") or []
    if isinstance(include, str):
        return [json.loads(found) for found in re.findall(r"'(\[.*?\])'", include, re.DOTALL)]
    return [include]


def matrix_legs(matrix):
    """A matrix's legs by `arch` or `leg`, of its first include list."""
    lists = matrix_lists(matrix)
    return {leg.get("arch") or leg.get("leg") for leg in (lists[0] if lists else [])}


def check_step_output(name, job, output):
    """A leg's job output passes on the step output of the same name, so it can't read another leg's."""
    value = str((job.get("outputs") or {}).get(output, ""))
    if not re.fullmatch(rf"\$\{{\{{\s*steps\.[\w-]+\.outputs\.{re.escape(output)}\s*\}}\}}", value.strip()):
        return [f"{name}: output {output} isn't the step output {output}"]
    return []


def normalized(text):
    return re.sub(r"\s+", " ", str(text)).strip()


def check_called_matrix(name, jobs, matrix_job, legs):
    """The called workflow's one matrix job has exactly ios-legs.py's legs in each suite, each with its own output."""
    matrices = [job_name for job_name, job in jobs.items() if (job.get("strategy") or {}).get("matrix")]
    if matrices != [matrix_job]:
        return [f"{name}: the called workflow's matrix jobs are {matrices}, ios-legs.py checks [{matrix_job!r}]"], None
    job = jobs[matrix_job]
    include = job["strategy"]["matrix"].get("include")
    lists = matrix_lists(job["strategy"]["matrix"])
    if len(lists) != len(legs):
        return [f"{name}: the called workflow's {matrix_job} has {len(lists)} suites, ios-legs.py {len(legs)}"], None
    problems = []
    for (suite, suite_legs), entries in zip(legs.items(), lists):
        found = {entry.get("leg") for entry in entries}
        if set(suite_legs) != found:
            problems.append(f"{name}: ios-legs.py checks {suite} legs {sorted(suite_legs)}, the called workflow's "
                            f"{matrix_job} has {sorted(found)}")
        for leg, output in suite_legs.items():
            if output != f"passed_{leg.replace('-', '_')}":
                problems.append(f"{name}: ios-legs.py gives the leg {leg} the output {output}")
            else:
                problems += check_step_output(f"{name}: the called workflow's {matrix_job}", job, output)
    condition = re.search(r"fromJSON\((.*?)\s*&&\s*'\[", str(include), re.DOTALL)
    return problems, normalized(condition.group(1)) if condition else None


def check_legs_step(name, gate_name, gate, matrix_job, condition, output_step):
    """The gate's first step after the checkout runs ios-legs.py over its needs and the suite the matrix selects."""
    order = steps(gate)
    found = next((i for i, step in enumerate(order) if "scripts/ios-legs.py" in step.get("run", "")), None)
    where = f"{name}: the called workflow's {gate_name}"
    if found is None:
        return [f"{where} runs no scripts/ios-legs.py"]
    env = order[found].get("env") or {}
    problems = []
    if str(env.get("NEEDS", "")).replace(" ", "") != "${{toJSON(needs)}}":
        problems.append(f"{where}: ios-legs.py doesn't get NEEDS: ${{{{ toJSON(needs) }}}}")
    suite = re.fullmatch(r"\$\{\{\s*(.*?)\s*&&\s*'full'\s*\|\|\s*'smoke'\s*\}\}", str(env.get("SUITE", "")).strip(),
                         re.DOTALL)
    if condition is None or not suite or normalized(suite.group(1)) != condition:
        problems.append(f"{where}: ios-legs.py doesn't get the SUITE the {matrix_job} matrix selects")
    if any(step.get("run") for step in order[:found]) or len(order[:found]) != 1:
        problems.append(f"{where}: ios-legs.py isn't the first step after the checkout")
    if output_step not in [step.get("id") for step in order[found + 1:]]:
        problems.append(f"{where}: its output doesn't come from a step after ios-legs.py")
    return problems


def check_called_gate(name, called, output, ios):
    """The called workflow's output OUTPUT is written only by its final job, after ios-legs.py passed."""
    trigger = called.get("on", called.get(True)) or {}
    outputs = (trigger.get("workflow_call") or {}).get("outputs") or {}
    jobs = called.get("jobs") or {}
    value = str((outputs.get(output) or {}).get("value", ""))
    source = re.fullmatch(r"\$\{\{\s*jobs\.([\w-]+)\.outputs\.([\w-]+)\s*\}\}", value.strip())
    if not source:
        return [f"{name}: the called workflow has no output {output} from a job, which release-legs.py checks"]
    gate_name, gate_output = source.groups()
    if gate_output != output:
        return [f"{name}: the called workflow's output {output} reads {gate_output}, not {output}"]
    if gate_name not in jobs or output not in (jobs[gate_name].get("outputs") or {}):
        return [f"{name}: the called workflow's {gate_name} declares no output {output}"]
    gate = jobs[gate_name]
    problems = check_step_output(f"{name}: the called workflow's {gate_name}", gate, output)
    needs = gate.get("needs") or []
    needs = [needs] if isinstance(needs, str) else needs
    missing = [job for job, inner in jobs.items()
               if job != gate_name and job not in needs and "always()" not in str(inner.get("if", ""))]
    if missing:
        problems.append(f"{name}: the called workflow's {gate_name} doesn't need {missing}")
    matrix_job, legs = ios
    found, condition = check_called_matrix(name, jobs, matrix_job, legs)
    problems += found
    if matrix_job not in needs:
        problems.append(f"{name}: the called workflow's {gate_name} doesn't need {matrix_job}")
    step = re.fullmatch(r"\$\{\{\s*steps\.([\w-]+)\.outputs\.[\w-]+\s*\}\}", str(gate["outputs"][output]).strip())
    return problems + check_legs_step(name, gate_name, gate, matrix_job, condition, step and step.group(1))


def check_calls(jobs, gates, load_called, ios):
    """Each job that calls a local workflow is in publish's needs and GATES, and that workflow keeps its gate."""
    problems = []
    needs = jobs.get("publish", {}).get("needs") or []
    needs = [needs] if isinstance(needs, str) else needs
    calls = {name for name, job in jobs.items() if str(job.get("uses", "")).startswith("./")}
    for name in sorted(calls):
        if name not in needs:
            problems.append(f"publish: doesn't need {name}, which calls a workflow")
        if name not in gates:
            problems.append(f"{name}: calls a workflow, and release-legs.py checks no output of it")
        else:
            problems += check_called_gate(name, load_called(jobs[name]["uses"]), gates[name], ios)
    for name in gates:
        if name not in calls:
            problems.append(f"{name}: release-legs.py checks it, yet it calls no workflow")
    return problems


def check_legs(jobs, legs):
    """Every matrix job's legs reach the gate that runs first in `publish`."""
    problems = []
    publish = jobs.get("publish", {})
    needs = publish.get("needs") or []
    needs = [needs] if isinstance(needs, str) else needs
    gated = set()
    for name, job in jobs.items():
        matrix = (job.get("strategy") or {}).get("matrix")
        if not matrix:
            continue
        gated.add(name)
        if name not in needs:
            problems.append(f"publish: doesn't need the matrix job {name}")
        arches = matrix_legs(matrix)
        if name not in legs:
            problems.append(f"{name}: a matrix job release-legs.py doesn't check")
        elif set(legs[name]) != arches:
            problems.append(f"{name}: release-legs.py checks legs {sorted(legs[name])}, the matrix has {sorted(arches)}")
        else:
            declared = job.get("outputs") or {}
            if len(set(legs[name].values())) != len(legs[name]):
                problems.append(f"{name}: release-legs.py gives two legs the same output")
            for output in legs[name].values():
                if output not in declared:
                    problems.append(f"{name}: declares no output {output}, which release-legs.py checks")
                else:
                    problems += check_step_output(name, job, output)
    for name in legs:
        if name not in gated:
            problems.append(f"{name}: release-legs.py checks it, yet it is no matrix job")
    order = steps(publish)
    gate = next((i for i, step in enumerate(order) if "scripts/release-legs.py" in step.get("run", "")), None)
    if gate is None:
        problems.append("publish: no step runs scripts/release-legs.py")
    else:
        if (order[gate].get("env") or {}).get("NEEDS", "").replace(" ", "") != "${{toJSON(needs)}}":
            problems.append("publish: release-legs.py doesn't get NEEDS: ${{ toJSON(needs) }}")
        if any(step.get("run") for step in order[:gate]) or len(order[:gate]) != 1:
            problems.append("publish: release-legs.py isn't the first step after the checkout")
    return problems


def check_proof_step(finder):
    """`ios-proof` first runs its script on the release commit, and passes on that step's output."""
    problems = check_step_output("ios-proof", finder, "run_id")
    order = steps(finder)
    found = next((i for i, step in enumerate(order) if "scripts/ios-proof.py" in step.get("run", "")), None)
    if found is None:
        return problems + ["ios-proof: no step runs scripts/ios-proof.py"]
    step = order[found]
    if step["run"].strip() != 'python3 scripts/ios-proof.py "$RELEASE_COMMIT"':
        problems.append("ios-proof: must run exactly scripts/ios-proof.py on $RELEASE_COMMIT")
    if (step.get("env") or {}).get("RELEASE_COMMIT") != RELEASE_COMMIT:
        problems.append("ios-proof: RELEASE_COMMIT isn't the release commit")
    if found != 1 or (order[0].get("with") or {}).get("ref") != RELEASE_COMMIT:
        problems.append("ios-proof: the script isn't the first step after the checkout of the release commit")
    if (finder.get("outputs") or {}).get("run_id") != f"${{{{ steps.{step.get('id')}.outputs.run_id }}}}":
        problems.append("ios-proof: run_id isn't the output of the step that runs scripts/ios-proof.py")
    if not all(step.get("continue-on-error") is True for step in order):
        problems.append("ios-proof: a step that fails stops publish, also when ios-tests passes")
    limit = finder.get("timeout-minutes", 0)
    if sum(step.get("timeout-minutes", limit) for step in order) >= limit:
        problems.append("ios-proof: its steps can reach the time limit of the job, which stops publish")
    return problems


def check_proof(jobs, load_called, proofs, expected):
    """The full iOS suite is skipped on a publishing run only for the run that `ios-proof` accepted."""
    if proofs != {"ios-tests": ("ios-proof", "run_id")}:
        return [f"release-legs.py's PROOFS is {proofs}: only ios-proof's run_id may stand for ios-tests"]
    missing = [name for name in ("ios-proof", "ios-tests", "publish") if name not in jobs]
    if missing:
        return [f"{name}: missing" for name in missing]
    finder, suite, publish = jobs["ios-proof"], jobs["ios-tests"], jobs["publish"]
    problems = check_proof_step(finder)
    if finder.get("permissions") != PERMISSIONS["ios-proof"]:
        problems.append("ios-proof: can't read the runs of ios.yml without its permissions")
    if condition(finder.get("if")) != PUBLISHING:
        problems.append("ios-proof: doesn't run exactly when publishing")
    if set(suite.get("needs") or []) != {"version", "ios-proof"}:
        problems.append("ios-tests: must need version and ios-proof")
    if condition(suite.get("if")) != UNPROVED:
        problems.append("ios-tests: doesn't run on each publishing run that ios-proof gives no run for")
    if "ios-proof" not in (publish.get("needs") or []):
        problems.append("publish: doesn't need ios-proof, whose run it accepts for ios-tests")
    if set(conjuncts(condition(publish.get("if"))) or []) != PUBLISH_PARTS | {SIGNED}:
        problems.append("publish: its condition isn't the one that accepts a skipped ios-tests only with ios-proof's run")
    if (suite.get("with") or {}).get("suite") != "full":
        problems.append("ios-tests: doesn't run the full suite")
    return problems + check_proof_names(load_called(suite.get("uses", "")), expected)


def check_proof_names(called, expected):
    """The jobs ios-proof.py expects of a full run are exactly those the called workflow makes."""
    names = set()
    for name, job in (called.get("jobs") or {}).items():
        matrix = (job.get("strategy") or {}).get("matrix")
        if not matrix:
            names.add(job.get("name", name))
        elif job.get("name") != "${{ matrix.leg }}":
            return [f"ios-tests: the called workflow's {name} legs don't carry their own names, which ios-proof.py reads"]
        else:
            names |= matrix_legs(matrix)
    if names != expected:
        return [f"ios-tests: ios-proof.py expects the jobs {sorted(expected)}, the called workflow has {sorted(names)}"]
    return []


def check_gate(jobs):
    approve = jobs.get("approve")
    if approve is None:
        return ["approve: missing"]
    if environment(approve) != "release-gate":
        return ["approve: must use the release-gate environment"]
    return []


def load_local(uses):
    return load(ROOT / uses)


def check(workflow, legs=None, load_called=load_local, gates=None, ios=None, proofs=None):
    """The list of violations, empty when the workflow keeps every invariant."""
    problems = []
    if any(SECRETS.search(str(value)) for value in (workflow.get("env") or {}).values()):
        problems.append("workflow env: references a secret")
    if workflow.get("permissions") != {"contents": "read"}:
        problems.append("workflow permissions: must be exactly contents: read")
    jobs = workflow.get("jobs") or {}
    for name, job in jobs.items():
        problems += check_job(name, job)
    problems += check_gate(jobs)
    problems += check_linux_web_engine(jobs.get("linux", {}))
    problems += check_legs(jobs, release_legs() if legs is None else legs)
    problems += check_calls(jobs, release_gates() if gates is None else gates, load_called,
                            ios_legs() if ios is None else ios)
    problems += check_proof(jobs, load_called, release_proofs() if proofs is None else proofs, proof_jobs())
    if "publish" in jobs:
        problems += check_publish(jobs["publish"])
    else:
        problems.append("publish: missing")
    return problems


def load(path):
    with open(path) as source:
        return yaml.safe_load(source)


def self_test():
    workflow = load(WORKFLOW)
    problems = check(workflow)
    assert not problems, "release.yml:\n  " + "\n  ".join(problems)

    def caught(expected, change):
        broken = copy.deepcopy(workflow)
        change(broken["jobs"], broken)
        found = check(broken)
        assert any(expected in problem for problem in found), (expected, found)

    def edit_run(job, needle, old, new):
        """Replace OLD with NEW in the one run block of JOB that contains NEEDLE."""
        for step in job["steps"]:
            if needle in step.get("run", ""):
                assert old in step["run"], (needle, old)
                step["run"] = step["run"].replace(old, new)
                return
        raise AssertionError(f"no run block with {needle!r}")

    def add_run(job, command):
        job["steps"].append({"run": command})

    # the gate
    caught("approve: missing", lambda j, w: j.pop("approve"))
    caught("must use the release-gate environment", lambda j, w: j["approve"].pop("environment"))
    caught("must use the release-gate environment", lambda j, w: j["approve"].update(environment="release-gat"))
    # builders and signers
    caught("builds, yet uses an environment", lambda j, w: j["android-build"].update(environment="release"))
    caught("without needing approve", lambda j, w: j["checksums"].update(environment="Release"))
    caught("without a condition that requires approve", lambda j, w: j["android-sign"].update(environment="release"))
    caught("without a condition that requires approve", lambda j, w: j["macos-sign"].update(environment="release"))
    caught("without a condition that requires approve", lambda j, w: j["android-sign"].update(
        environment="${{ needs.version.outputs.signed_run == 'true' && 'release' || 'release' }}"))
    caught("without needing approve", lambda j, w: j["android-sign"].update(needs=["version", "android-build"]))
    caught("without a condition that requires approve",
           lambda j, w: j["publish"].update({"if": "needs.version.outputs.signed_run == 'true'"}))
    caught("without a condition that requires approve", lambda j, w: j["macos-sign"].update(
        {"if": "needs.approve.result == 'success' || needs.approve.result == 'skipped'"}))
    caught("without a condition that requires approve", lambda j, w: j["macos-sign"].update(
        {"if": "!cancelled() && (needs.approve.result == 'success' || needs.approve.result != 'failure')"}))
    caught("without a condition that requires approve", lambda j, w: j["android-sign"].update(
        {"if": "needs.approve.result == 'success' && needs.android-build.result == 'success' || always()"}))
    caught("restores a cache", lambda j, w: j["android-sign"]["steps"].insert(0, {"uses": "actions/cache@abc"}))
    caught("restores a cache", lambda j, w: j["macos-sign"]["steps"].insert(
        0, {"uses": "actions/setup-python@abc", "with": {"python-version": "3.13", "cache": "pip"}}))
    caught("restores a cache", lambda j, w: j["publish"]["steps"].insert(0, {"uses": "actions/setup-go@abc"}))
    caught("builds, yet uses an environment", lambda j, w: add_run(j["publish"], "cargo build --release"))
    caught("builds, yet uses an environment", lambda j, w: add_run(j["macos-sign"], "scripts/build-ghostty-vt.sh"))
    # the e2e suite's feature
    for build in ("linux", "windows-build", "macos-build"):
        for option in ("--features ngterm-gpui/e2e-feed", "--features=e2e-feed", "-F e2e-feed", "-Fe2e-feed",
                       "--all-features", "\\\n  --features e2e-feed"):
            caught("selects cargo features", lambda j, w, b=build, o=option: edit_run(
                j[b], "cargo build", "cargo build --locked", f"cargo build --locked {o}"))
    # secrets
    caught("references a secret at job level",
           lambda j, w: j["checksums"].setdefault("env", {}).update(KEY="${{ secrets.X }}"))
    caught("references a secret at job level",
           lambda j, w: j["checksums"].setdefault("env", {}).update(KEY="${{ secrets['X'] }}"))
    caught("references a secret at job level",
           lambda j, w: j["checksums"].setdefault("env", {}).update(ALL="${{ toJSON(secrets) }}"))
    caught("passes secrets at job level", lambda j, w: j["checksums"].update(secrets="inherit"))
    caught("references a secret at job level",
           lambda j, w: j["publish"].setdefault("env", {}).update(KEY="${{ SECRETS.MINISIGN_SECRET_KEY }}"))
    caught("workflow env: references a secret", lambda j, w: w.setdefault("env", {}).update(K="${{ secrets.X }}"))
    # permissions
    caught("widens permissions", lambda j, w: j["checksums"].update(permissions={"contents": "write"}))
    caught("aren't", lambda j, w: j["publish"].update(permissions={"contents": "write", "packages": "write"}))
    caught("aren't", lambda j, w: j["linux"]["permissions"].update(packages="write"))
    caught("workflow permissions", lambda j, w: w.update(permissions={"contents": "write"}))
    # publishing only
    caught("doesn't run only when publishing", lambda j, w: j.update(
        aur={"needs": ["publish"], "if": "needs.version.outputs.signed_run == 'true'", "steps": [{"run": "true"}]}))
    caught("doesn't run only when publishing", lambda j, w: j.update(
        aur={"needs": ["publish"], "steps": [{"run": "true"}],
             "if": "needs.version.outputs.publishing == 'true' || needs.version.outputs.rehearsal == 'true'"}))

    def release_step_if(new):
        def change(j, w):
            for step in j["publish"]["steps"]:
                if "gh release" in step.get("run", ""):
                    if new is None:
                        step.pop("if", None)
                    else:
                        step["if"] = new
        return change
    caught("writes the release or attests", release_step_if(None))
    caught("writes the release or attests",
           release_step_if(f"{PUBLISHING} || needs.version.outputs.rehearsal == 'true'"))
    caught("writes the release or attests",
           lambda j, w: j["checksums"]["steps"].append({"uses": "softprops/action-gh-release@abc"}))
    caught("writes the release or attests",
           lambda j, w: add_run(j["checksums"], "gh api -X PATCH repos/o/r/releases/1 -f draft=false"))
    caught("writes the release or attests", lambda j, w: add_run(
        j["checksums"], "gh api \\\n  --method PATCH \\\n  /repos/o/r/releases/1 \\\n  -F draft=false"))
    caught("writes the release or attests",
           lambda j, w: add_run(j["checksums"], 'gh \\\n  release create "$RELEASE_TAG" --verify-tag'))
    caught("writes the release or attests",
           lambda j, w: add_run(j["checksums"], 'gh -R "$GH_REPO" release edit "$RELEASE_TAG" --draft=false'))
    caught("writes the release or attests",
           lambda j, w: add_run(j["checksums"], 'gh --repo o/r api -X PATCH /repos/o/r/releases/1'))
    caught("writes the release or attests", lambda j, w: add_run(
        j["checksums"], 'python3 scripts/release-artifacts.py web-engine-publish dist "$COMMIT" "$LINUX_X86_64"'))
    # the release
    caught("publish: missing", lambda j, w: j.pop("publish"))
    caught("no IOS manifest", lambda j, w: j["publish"]["env"].pop("IOS"))
    caught("`release-artifacts.py ids` leaves out SUMS",
           lambda j, w: edit_run(j["publish"], "release-artifacts.py ids", ' "$SUMS"', ""))
    caught("`release-artifacts.py check` leaves out ANDROID",
           lambda j, w: edit_run(j["publish"], "release-artifacts.py check", ' "$ANDROID"', ""))
    caught("asset list leaves out ANDROID",
           lambda j, w: edit_run(j["publish"], "release-artifacts.py assets", ' "$ANDROID"', ""))
    caught("doesn't send SHA256SUMS.minisig",
           lambda j, w: edit_run(j["publish"], "gh release upload", ' "${signature[@]}"', ""))
    caught("doesn't send SHA256SUMS",
           lambda j, w: edit_run(j["publish"], "gh release upload", " SHA256SUMS ", " "))
    caught("doesn't send the release assets",
           lambda j, w: edit_run(j["publish"], "gh release upload", ' "${assets[@]}"', ""))
    # the web engine runtimes
    caught("no `release-artifacts.py web-engine-publish` step", lambda j, w: j["publish"]["steps"].__setitem__(
        slice(None), [s for s in j["publish"]["steps"] if "web-engine-publish" not in s.get("run", "")]))
    caught("`web-engine-publish` leaves out LINUX_AARCH64",
           lambda j, w: edit_run(j["publish"], "web-engine-publish", ' "$LINUX_AARCH64"', ""))
    caught("no step takes the app release out of draft",
           lambda j, w: edit_run(j["publish"], "gh release edit", '--draft=false', ''))
    caught("no step takes the app release out of draft", lambda j, w: edit_run(
        j["publish"], "gh release edit", 'gh release edit "$RELEASE_TAG" --draft=false',
        'gh api -X PATCH repos/o/r/releases/1 -F draft=false'))
    caught("linux: the manifest must mark its runtime",
           lambda j, w: edit_run(j["linux"], "release-artifacts.py manifest",
                                 ' --web-engine "$WEB_ENGINE_ARCHIVE"', ""))

    def undraft_first(j, w):
        job_steps = j["publish"]["steps"]
        engine = next(s for s in job_steps if "web-engine-publish" in s.get("run", ""))
        job_steps.remove(engine)
        job_steps.append(engine)
    caught("leaves draft before", undraft_first)
    # matrix legs
    caught("publish: doesn't need the matrix job macos-verify",
           lambda j, w: j["publish"]["needs"].remove("macos-verify"))
    caught("macos-verify: output verified_arm64 isn't the step output verified_arm64",
           lambda j, w: j["macos-verify"]["outputs"].update(
               verified_arm64="${{ steps.passed.outputs.verified_x86_64 }}"))
    caught("macos-verify: declares no output verified_arm64",
           lambda j, w: j["macos-verify"]["outputs"].pop("verified_arm64"))
    caught("the matrix has ['aarch64', 'riscv64', 'x86_64']",
           lambda j, w: j["linux"]["strategy"]["matrix"]["include"].append({"os": "x", "arch": "riscv64"}))
    caught("windows-build: a matrix job release-legs.py doesn't check",
           lambda j, w: j["windows-build"].update(strategy={"matrix": {"include": [{"arch": "x86_64"}]}}))
    caught("macos-verify: release-legs.py checks it, yet it is no matrix job",
           lambda j, w: j["macos-verify"].pop("strategy"))
    caught("publish: no step runs scripts/release-legs.py", lambda j, w: j["publish"]["steps"].__setitem__(
        slice(None), [s for s in j["publish"]["steps"] if "release-legs.py" not in s.get("run", "")]))
    caught("release-legs.py doesn't get NEEDS",
           lambda j, w: next(s for s in j["publish"]["steps"] if "release-legs.py" in s.get("run", ""))
           .update(env={"NEEDS": "${{ toJSON(needs.version) }}"}))

    def gate_late(j, w):
        job_steps = j["publish"]["steps"]
        gate = next(s for s in job_steps if "release-legs.py" in s.get("run", ""))
        job_steps.remove(gate)
        job_steps.append(gate)
    caught("isn't the first step after the checkout", gate_late)
    ios = load(ROOT / ".github/workflows/ios.yml")

    def called_caught(expected, change):
        broken = copy.deepcopy(ios)
        change(broken)
        found = check(workflow, load_called=lambda uses: broken)
        assert any(expected in problem for problem in found), (expected, found)
    called_caught("ios-tests: the called workflow has no output passed",
                  lambda w: w[True]["workflow_call"]["outputs"].pop("passed"))
    called_caught("ios-tests: the called workflow's output passed reads passed_ui_phone_1, not passed",
                  lambda w: w[True]["workflow_call"]["outputs"]["passed"].update(
                      value="${{ jobs.ui.outputs.passed_ui_phone_1 }}"))
    called_caught("ios-tests: the called workflow's results declares no output passed",
                  lambda w: w[True]["workflow_call"]["outputs"]["passed"].update(
                      value="${{ jobs.results.outputs.passed }}"))
    called_caught("ios-tests: the called workflow's passed: output passed isn't the step output passed",
                  lambda w: w["jobs"]["passed"]["outputs"].update(passed="true"))
    called_caught("ios-tests: the called workflow's passed doesn't need ['lint']",
                  lambda w: w["jobs"]["passed"]["needs"].remove("lint"))
    called_caught("ios-tests: the called workflow's passed doesn't need ui",
                  lambda w: w["jobs"]["passed"]["needs"].remove("ui"))
    called_caught("ios-tests: the called workflow's ui: output passed_ui_smoke_tablet isn't the step output",
                  lambda w: w["jobs"]["ui"]["outputs"].pop("passed_ui_smoke_tablet"))
    called_caught("ios-tests: the called workflow's ui: output passed_ui_tablet_2 isn't the step output",
                  lambda w: w["jobs"]["ui"]["outputs"].update(
                      passed_ui_tablet_2="${{ steps.passed.outputs.passed_ui_tablet_1 }}"))
    called_caught("ios-tests: ios-legs.py checks full legs ['ui-phone-1', 'ui-phone-2', 'ui-tablet-1', 'ui-tablet-2'], "
                  "the called workflow's ui has ['ui-phone-1', 'ui-phone-2', 'ui-tablet-1', 'ui-tablet-3']",
                  lambda w: w["jobs"]["ui"]["strategy"]["matrix"].update(include=w["jobs"]["ui"]["strategy"]["matrix"][
                      "include"].replace('"ui-tablet-2"', '"ui-tablet-3"')))
    called_caught("ios-tests: ios-legs.py checks smoke legs",
                  lambda w: w["jobs"]["ui"]["strategy"]["matrix"].update(include=w["jobs"]["ui"]["strategy"]["matrix"][
                      "include"].replace('"ui-smoke-tablet"', '"ui-smoke-tablet-2"')))
    called_caught("ios-tests: the called workflow's matrix jobs are ['ui', 'lint']",
                  lambda w: w["jobs"]["lint"].update(strategy={"matrix": {"include": [{"leg": "x"}]}}))
    called_caught("ios-tests: the called workflow's matrix jobs are []", lambda w: w["jobs"]["ui"].pop("strategy"))
    called_caught("ios-tests: the called workflow's passed runs no scripts/ios-legs.py",
                  lambda w: w["jobs"]["passed"]["steps"].pop(1))
    called_caught("ios-tests: the called workflow's passed: ios-legs.py doesn't get NEEDS",
                  lambda w: w["jobs"]["passed"]["steps"][1]["env"].update(NEEDS="${{ toJSON(needs.ui) }}"))
    called_caught("ios-tests: the called workflow's passed: ios-legs.py doesn't get the SUITE the ui matrix selects",
                  lambda w: w["jobs"]["passed"]["steps"][1]["env"].update(
                      SUITE="${{ inputs.suite == 'full' && 'full' || 'smoke' }}"))
    called_caught("ios-tests: the called workflow's passed: ios-legs.py isn't the first step after the checkout",
                  lambda w: w["jobs"]["passed"]["steps"].insert(1, {"run": "true"}))
    called_caught("ios-tests: the called workflow's passed: its output doesn't come from a step after ios-legs.py",
                  lambda w: w["jobs"]["passed"]["steps"].insert(1, w["jobs"]["passed"]["steps"].pop()))
    caught("publish: doesn't need ios-tests, which calls a workflow",
           lambda j, w: j["publish"]["needs"].remove("ios-tests"))
    caught("archive: calls a workflow, and release-legs.py checks no output of it",
           lambda j, w: j.update(archive={"needs": "version", "uses": "./.github/workflows/ios.yml"}))
    found = check(workflow, gates={})
    assert any("ios-tests: calls a workflow, and release-legs.py checks no output of it" in p for p in found), found
    found = check(workflow, gates={"ios-tests": "passed", "linux": "passed"})
    assert any("linux: release-legs.py checks it, yet it calls no workflow" in p for p in found), found
    found = check(workflow, gates={"ios-tests": "ok"})
    assert any("ios-tests: the called workflow has no output ok" in p for p in found), found
    # the reused proof
    caught("ios-proof: missing", lambda j, w: j.pop("ios-proof"))
    caught("ios-proof: doesn't run exactly when publishing", lambda j, w: j["ios-proof"].pop("if"))
    caught("ios-proof: permissions", lambda j, w: j["ios-proof"]["permissions"].update(actions="write"))
    caught("ios-proof: can't read the runs", lambda j, w: j["ios-proof"].pop("permissions"))
    caught("ios-proof: output run_id isn't the step output run_id",
           lambda j, w: j["ios-proof"]["outputs"].update(run_id="1"))
    caught("ios-proof: run_id isn't the output of the step that runs",
           lambda j, w: j["ios-proof"]["outputs"].update(run_id="${{ steps.other.outputs.run_id }}"))
    caught("ios-proof: no step runs scripts/ios-proof.py", lambda j, w: j["ios-proof"]["steps"].pop(1))
    caught("ios-proof: must run exactly", lambda j, w: edit_run(
        j["ios-proof"], "ios-proof.py", '"$RELEASE_COMMIT"', '"$RELEASE_COMMIT"\necho run_id=1 >> "$GITHUB_OUTPUT"'))
    caught("ios-proof: RELEASE_COMMIT isn't the release commit",
           lambda j, w: j["ios-proof"]["steps"][1]["env"].update(RELEASE_COMMIT="${{ github.sha }}"))
    caught("ios-proof: the script isn't the first step", lambda j, w: j["ios-proof"]["steps"].insert(1, {"run": "true"}))
    caught("ios-proof: the script isn't the first step",
           lambda j, w: j["ios-proof"]["steps"][0]["with"].update(ref="main"))
    for index in (0, 1):
        caught("ios-proof: a step that fails stops publish",
               lambda j, w, i=index: j["ios-proof"]["steps"][i].pop("continue-on-error"))
        caught("ios-proof: its steps can reach the time limit",
               lambda j, w, i=index: j["ios-proof"]["steps"][i].pop("timeout-minutes"))
    caught("ios-tests: must need version and ios-proof", lambda j, w: j["ios-tests"].update(needs=["version"]))
    for weaker in (PUBLISHING, f"{PUBLISHING} && needs.ios-proof.result != 'success'",
                   f"!cancelled() && {PUBLISHING} && needs.ios-proof.result == 'success'"):
        caught("ios-tests: doesn't run on each publishing run", lambda j, w, c=weaker: j["ios-tests"].update({"if": c}))
    caught("ios-tests: doesn't run the full suite", lambda j, w: j["ios-tests"]["with"].update(suite="smoke"))
    caught("publish: doesn't need ios-proof", lambda j, w: j["publish"]["needs"].remove("ios-proof"))
    for old, new in ((" && needs.ios-proof.outputs.run_id != ''", ""),
                     ("!contains(needs.*.result, 'failure')", "true"),
                     ("!contains(needs.*.result, 'cancelled')", "true"),
                     ("needs.ios-tests.result == 'skipped'", "needs.ios-tests.result != 'success'")):
        assert old in condition(workflow["jobs"]["publish"]["if"]), old
        caught("publish: its condition isn't the one", lambda j, w, o=old, n=new: j["publish"].update(
            {"if": condition(j["publish"]["if"]).replace(o, n)}))
    found = check(workflow, proofs={**release_proofs(), "linux": ("ios-proof", "run_id")})
    assert any("only ios-proof's run_id may stand for ios-tests" in p for p in found), found
    called_caught("ios-tests: ios-proof.py expects the jobs", lambda w: w["jobs"].update(extra={"runs-on": "x"}))
    called_caught("ios-tests: ios-proof.py expects the jobs", lambda w: w["jobs"]["lint"].update(name="lint"))
    called_caught("ios-tests: the called workflow's ui legs don't carry their own names",
                  lambda w: w["jobs"]["ui"].update(name="ui"))
    matrix_job, legs = ios_legs()
    broken = copy.deepcopy(legs)
    broken["full"]["ui-phone-1"] = "passed_ui_tablet_1"
    found = check(workflow, ios=(matrix_job, broken))
    assert any("ios-tests: ios-legs.py gives the leg ui-phone-1 the output passed_ui_tablet_1" in p for p in found), found
    found = check(workflow, ios=(matrix_job, {"full": legs["full"]}))
    assert any("ios-tests: the called workflow's ui has 2 suites, ios-legs.py 1" in p for p in found), found
    broken = copy.deepcopy(release_legs())
    broken["macos-verify"].pop("arm64")
    found = check(workflow, broken)
    assert any("macos-verify: release-legs.py checks legs ['x86_64']" in p for p in found), found
    broken = copy.deepcopy(release_legs())
    broken["macos-verify"]["arm64"] = "verified_x86_64"
    found = check(workflow, broken)
    assert any("macos-verify: release-legs.py gives two legs the same output" in p for p in found), found
    print("check-release-workflow self-test: ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        if len(sys.argv) > 2:
            sys.exit("usage: scripts/check-release-workflow.py [WORKFLOW] | --self-test")
        path = Path(sys.argv[1]) if len(sys.argv) == 2 else WORKFLOW
        found = check(load(path))
        for problem in found:
            print(f"::error::{path.name}: {problem}", file=sys.stderr)
        if found:
            sys.exit(1)
        print(f"{path.name}: every release invariant holds")
