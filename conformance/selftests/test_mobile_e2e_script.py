"""scripts/test-mobile-e2e.sh, the headless app's e2e runner: its plain run and its `--coverage` run (the instrumented
build and stage, the pooled profiles the tests' processes get, the headless app's other e2e on the same build, the
report and the exit codes). Each case runs the real script over a copy of it, its library and the pins, with stand-in
cargo, stage.sh, uname and Python; nothing is built and no test or profile is real."""

import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
from collections.abc import Iterator
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = "scripts/test-mobile-e2e.sh"
WRAPPER = "/stand-in/cargo-llvm-cov"

# A process a test leaves running, as a session server in its idle grace: it records its pid, then writes its profile
# into the pool when it ends.
LEFTOVER = (
    "import os, sys, time; open(os.path.join(sys.argv[2], 'leftover.pid'), 'w').write(str(os.getpid())); "
    "time.sleep(float(sys.argv[1])); open(os.path.join(sys.argv[2], 'headless-late.profraw'), 'w').write('late')"
)

# Logs each call with the environment the script gave it; `llvm-cov show-env` prints an instrumenting environment;
# `test -p ngterm-session` leaves a process behind with LEFTOVER_SECONDS.
CARGO = f'''
import json, os, subprocess, sys
LEFTOVER = {LEFTOVER!r}
args = sys.argv[1:]
HAS_LLVM_COV = os.path.exists(os.path.join(os.path.dirname(sys.argv[0]), "cargo-llvm-cov"))
keys = ("RUSTC_WRAPPER", "CARGO_TARGET_DIR", "LLVM_PROFILE_FILE", "E2E_BIN_DIR", "MOBILE_E2E_STAGE",
        "NGTERM_CALLER")
env = {{key: os.environ[key] for key in keys if key in os.environ}}
pool = os.environ.get("LLVM_PROFILE_FILE")
if pool:
    env["pool"] = sorted(os.listdir(os.path.dirname(pool)))
with open(os.environ["TOOL_LOG"], "a") as log:
    log.write(json.dumps(["cargo", args, env]) + "\\n")
if args[-1:] == ["--list"]:
    color = args[args.index("--color") + 1] if "--color" in args else os.environ.get("CARGO_TERM_COLOR")
    bold, end = ("\\033[1m\\033[96m", "\\033[0m") if color == "always" else ("", "")
    print(f"Installed Commands:\\n    {{bold}}build{{end}}")
    if HAS_LLVM_COV:
        print(f"    {{bold}}llvm-cov{{end}}")
elif args[:2] == ["llvm-cov", "show-env"] and not HAS_LLVM_COV:
    sys.exit("error: no such command: `llvm-cov`")
elif args[:2] == ["llvm-cov", "show-env"] and "SHOW_ENV_ERROR" in os.environ:
    sys.exit(os.environ["SHOW_ENV_ERROR"])
elif args[:2] == ["llvm-cov", "show-env"]:
    print("export RUSTC_WRAPPER={WRAPPER}")
elif args[0] == "build" and "RUSTC_WRAPPER" in os.environ:
    sys.exit(int(os.environ.get("BUILD_STATUS", "0")))
elif args[0] == "test":
    if "LEFTOVER_SECONDS" in os.environ and args[2] == "ngterm-session":
        subprocess.Popen(
            [sys.executable, "-c", LEFTOVER, os.environ["LEFTOVER_SECONDS"], os.path.dirname(pool)],
            start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
    if "LIVE_DIR" in os.environ:
        with open(os.path.join(os.environ["MOBILE_E2E_WORK"], "live-dir"), "w") as live:
            live.write(os.environ["LIVE_DIR"])
    failing = os.environ.get("FAILING_TEST")
    sys.exit(101 if failing and failing in args else 0)
'''

# The staged ngterm-session, as the exit trap's reap runs it (env -i: the log's path is written in): logs its call and
# its profile path, and lists one session.
SESSION = '''
import json, os, sys
with open({log!r}, "a") as log:
    log.write(json.dumps(["ngterm-session", sys.argv[1:], {{"LLVM_PROFILE_FILE": os.environ.get("LLVM_PROFILE_FILE")}}]) + "\\n")
if sys.argv[1:] == ["list", "--short"]:
    print("left")
'''

PYTHON = '''
import json, os, sys
keys = ("RUSTC_WRAPPER", "CARGO_TARGET_DIR", "PYTHONPATH")
env = {key: os.environ[key] for key in keys if key in os.environ}
if "--profiles" in sys.argv:
    env["pool"] = sorted(os.listdir(sys.argv[sys.argv.index("--profiles") + 1]))
with open(os.environ["TOOL_LOG"], "a") as log:
    log.write(json.dumps([os.path.basename(sys.argv[0]), sys.argv[1:], env]) + "\\n")
if sys.argv[1] == "-c":
    sys.exit(1 if os.path.basename(sys.argv[0]) in os.environ.get("WITHOUT_TOMLLIB", "").split() else 0)
sys.exit(int(os.environ.get("REPORT_STATUS", "0")))
'''

# scripts/stage.sh: the destination's bin/, and the call logged with the build it stages from
STAGE = '''#!/usr/bin/env bash
mkdir -p "$1/bin"
[[ -z "${STAGE_SESSION:-}" ]] || cp "$STAGE_SESSION" "$1/bin/ngterm-session"
printf '["stage", ["%s", "%s", "%s"], {"CARGO_TARGET_DIR": "%s"}]\\n' "$1" "$2" "$3" "$CARGO_TARGET_DIR" >>"$TOOL_LOG"
'''


class Checkout:
    """The script, its library and the pins as a repository of their own, with stand-in tools first on PATH."""

    def __init__(self, root: Path, short: Path) -> None:
        self.root = root
        self.short = short
        for name in (SCRIPT, "scripts/lib/native.sh", "scripts/lib/llvm-cov-env.sh", "build/pins.env"):
            destination = root / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO / name, destination)
        stage = root / "scripts/stage.sh"
        stage.write_text(STAGE)
        stage.chmod(0o755)
        tests = root / "crates/ngterm-headless/tests"
        tests.mkdir(parents=True)
        for name in ("lifecycle.rs", "agent_hooks.rs"):
            (tests / name).write_text("")
        self.target = root / "target"
        self.cov = self.target / "llvm-cov-target"
        self.bin = root / "bin"
        self.bin.mkdir()
        self.log = root / "calls.jsonl"
        self.env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith(("NGTERM_", "AGTERM_", "LLVM_", "CARGO_LLVM_COV", "__CARGO_LLVM_COV"))
            and key not in ("PYTHON", "CARGO_TARGET_DIR", "RUSTC_WRAPPER", "MOBILE_E2E_WORK_ROOT", "CI")
        }
        self.env.update(
            PATH=f"{self.bin}{os.pathsep}{os.environ['PATH']}",
            TOOL_LOG=str(self.log),
            NGTERM_CALLER="the caller's",
            TMPDIR=str(short),
        )
        self.tool("uname", 'echo Linux\n', shell=True)
        self.tool("cargo", CARGO)
        self.tool("cargo-llvm-cov", "exit 1\n", shell=True)
        toolchain = root / "toolchain/lib/rustlib/host"
        self.llvm_tools = toolchain / "bin"
        self.llvm_tools.mkdir(parents=True)
        for name in ("llvm-cov", "llvm-profdata"):
            self.tool(name, "exit 1\n", shell=True).rename(self.llvm_tools / name)
        self.tool("rustc", f'printf "%s\\n" "{toolchain}/lib"\n', shell=True)
        for name in ("python3", "python", "python3.13", "python3.12", "python3.11"):
            self.tool(name, PYTHON)

    def tool(self, name: str, body: str, shell: bool = False) -> Path:
        path = self.bin / name
        path.write_text(("#!/usr/bin/env bash\n" if shell else f"#!{sys.executable}\n") + body)
        path.chmod(0o755)
        return path

    def run(self, *args: str, **env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(self.root / SCRIPT), *args],
            env={**self.env, **env},
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )

    def calls(self) -> list[list]:
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def cargo(self, command: str) -> list[tuple[list[str], dict]]:
        return [(args, env) for tool, args, env in self.calls() if tool == "cargo" and args[0] == command]

    def report(self) -> list[tuple[list[str], dict]]:
        return [(args, env) for tool, args, env in self.calls() if tool.startswith("python") and args[0] == "-m"]


    def work(self) -> Path:
        """The scratch directory the tests got (MOBILE_E2E_STAGE is its stage/)."""
        _, env = self.cargo("test")[0]
        return Path(env["MOBILE_E2E_STAGE"]).parent


@pytest.fixture
def checkout(tmp_path: Path) -> Iterator[Checkout]:
    # pytest's tmp_path is too long for the scratch directory's sockets: TMPDIR is a short one, so a run that keeps
    # its scratch directory leaves nothing behind
    short = Path(tempfile.mkdtemp(prefix="me2e-st", dir="/tmp"))
    try:
        yield Checkout(tmp_path / "repo", short)
    finally:
        shutil.rmtree(short)


# ROOT/me2e.XXXXXX/b/s/ngterm.sock must fit in 103 bytes: a root of 75 bytes fits, one of 76 does not
def padded(base: Path, length: int) -> Path:
    path = base / ("p" * (length - len(str(base)) - 1))
    assert len(str(path)) == length
    return path


def test_the_scratch_directory_is_made_in_a_target_dir_that_leaves_room_for_the_socket(checkout: Checkout) -> None:
    target = padded(checkout.short, 75)
    result = checkout.run(CARGO_TARGET_DIR=str(target))
    assert result.returncode == 0, result.stderr
    assert checkout.work().parent == target
    assert not checkout.work().exists()


def test_a_target_dir_too_long_for_the_socket_moves_the_scratch_directory_to_tmpdir(checkout: Checkout) -> None:
    result = checkout.run(CARGO_TARGET_DIR=str(padded(checkout.short, 76)))
    assert result.returncode == 0, result.stderr
    assert checkout.work().parent == checkout.short


def test_a_failed_run_keeps_the_moved_scratch_directory(checkout: Checkout) -> None:
    result = checkout.run(CARGO_TARGET_DIR=str(padded(checkout.short, 76)), FAILING_TEST="headless_e2e")
    assert result.returncode == 1
    assert checkout.work().parent == checkout.short and checkout.work().is_dir()
    assert f"its scratch directory is kept: {checkout.work()}\n" in result.stderr


def test_with_a_long_tmpdir_as_well_the_scratch_directory_goes_to_tmp(checkout: Checkout) -> None:
    long = padded(checkout.short, 76)
    long.mkdir()
    result = checkout.run(CARGO_TARGET_DIR=str(long / "target"), TMPDIR=str(long))
    assert result.returncode == 0, result.stderr
    assert checkout.work().parent == Path("/tmp")
    assert not checkout.work().exists()


def test_the_work_root_override_wins_over_a_short_target_dir(checkout: Checkout) -> None:
    root = checkout.short / "root"
    result = checkout.run(CARGO_TARGET_DIR=str(checkout.short / "t"), MOBILE_E2E_WORK_ROOT=str(root))
    assert result.returncode == 0, result.stderr
    assert checkout.work().parent == root


def test_a_work_root_override_too_long_for_the_socket_is_refused_before_cargo(checkout: Checkout) -> None:
    root = padded(checkout.short, 76)
    result = checkout.run(MOBILE_E2E_WORK_ROOT=str(root))
    assert result.returncode == 1
    assert result.stderr == (
        f"mobile e2e: MOBILE_E2E_WORK_ROOT is too long for the control socket ({root}/me2e.XXXXXX/b/s/ngterm.sock): "
        "give a shorter path\n"
    )
    assert checkout.calls() == []


def multibyte(base: Path, length: int) -> Path:
    """A path of LENGTH characters that is longer than 75 bytes, in two-byte characters after BASE."""
    path = base / ("ж" * (length - len(str(base)) - 1))
    assert len(str(path)) == length and len(os.fsencode(path)) > 75
    return path


def test_a_target_dir_that_fits_in_characters_but_not_in_bytes_moves_the_scratch_directory(
    checkout: Checkout,
) -> None:
    result = checkout.run(CARGO_TARGET_DIR=str(multibyte(checkout.short, 75)), LC_ALL="C.UTF-8")
    assert result.returncode == 0, result.stderr
    assert checkout.work().parent == checkout.short


def test_a_work_root_override_that_fits_in_characters_but_not_in_bytes_is_refused(checkout: Checkout) -> None:
    root = multibyte(checkout.short, 75)
    result = checkout.run(MOBILE_E2E_WORK_ROOT=str(root), LC_ALL="C.UTF-8")
    assert result.returncode == 1
    assert "MOBILE_E2E_WORK_ROOT is too long for the control socket" in result.stderr
    assert checkout.calls() == []


def test_a_plain_run_builds_stages_and_runs_the_mobile_e2e_alone(checkout: Checkout) -> None:
    result = checkout.run()
    assert result.returncode == 0, result.stderr
    assert result.stderr == "→ mobile e2e passed\n"
    [(build, build_env)] = checkout.cargo("build")
    assert build == ["build", "-p", "ngterm-headless", "-p", "ngterm-ctl", "-p", "ngterm-session"]
    assert "RUSTC_WRAPPER" not in build_env
    [stage] = [args for tool, args, env in checkout.calls() if tool == "stage"]
    assert stage[1:] == ["--profile", "debug"]
    assert [env for tool, args, env in checkout.calls() if tool == "stage"] == [{"CARGO_TARGET_DIR": str(checkout.target)}]
    [(test, test_env)] = checkout.cargo("test")
    assert test == ["test", "-p", "ngterm-mobile", "--test", "headless_e2e", "--", "--ignored", "--nocapture"]
    assert test_env["MOBILE_E2E_STAGE"] == f"{stage[0]}"
    assert not {"LLVM_PROFILE_FILE", "E2E_BIN_DIR", "NGTERM_CALLER"} & set(test_env)
    assert checkout.report() == []
    assert not (checkout.root / "target/llvm-cov-target").exists()


def test_a_coverage_run_measures_the_instrumented_stage_under_every_headless_e2e(checkout: Checkout) -> None:
    pool = checkout.cov / "headless-e2e"
    pool.mkdir(parents=True)
    (pool / "headless-stale.profraw").write_text("an earlier run's")
    result = checkout.run("--coverage", "report")
    assert result.returncode == 0, result.stderr
    built = checkout.cov / "debug"

    [(build, build_env)] = checkout.cargo("build")
    assert build == ["build", "-p", "ngterm-headless", "-p", "ngterm-ctl", "-p", "ngterm-session"]
    assert build_env == {"RUSTC_WRAPPER": WRAPPER, "CARGO_TARGET_DIR": str(checkout.cov), "NGTERM_CALLER": "the caller's"}
    [stage] = [(args, env) for tool, args, env in checkout.calls() if tool == "stage"]
    assert stage[1] == {"CARGO_TARGET_DIR": str(checkout.cov)}

    tests = checkout.cargo("test")
    assert [args for args, _ in tests] == [
        ["test", "-p", "ngterm-mobile", "--test", "headless_e2e", "--", "--ignored", "--nocapture"],
        # every target runs even when an earlier one fails
        ["test", "-p", "ngterm-headless", "--no-fail-fast", "--test", "agent_hooks", "--test", "lifecycle"],
        ["test", "-p", "ngterm-session", "--test", "e2e"],
    ]
    for _, env in tests:
        # built as usual: the tests' own processes write no profile, only the stage's programs they start do
        assert "RUSTC_WRAPPER" not in env and "CARGO_TARGET_DIR" not in env and "NGTERM_CALLER" not in env
        assert env["LLVM_PROFILE_FILE"] == f"{pool}/headless-%4m.profraw"
        assert env["E2E_BIN_DIR"] == str(built)
        assert env["MOBILE_E2E_STAGE"] == stage[0][0]
        assert env["pool"] == []

    [(report, report_env)] = checkout.report()
    assert report == [
        "-m", "agterm_conformance.code_coverage", "e2e", "--app", "headless", "--platform", "linux",
        "--profiles", str(pool), "--release-dir", str(built), "--stage-bin", f"{stage[0][0]}/bin",
        "--repo", str(checkout.root), "--out", str(checkout.root / "report"),
    ]
    assert report_env["RUSTC_WRAPPER"] == WRAPPER
    assert report_env["PYTHONPATH"] == str(checkout.root / "conformance")
    assert result.stderr.endswith(f"→ headless e2e coverage: {checkout.root / 'report'}/summary.md\n")


def test_a_coverage_run_without_cargo_llvm_cov_stops_before_the_build(checkout: Checkout) -> None:
    (checkout.bin / "cargo-llvm-cov").unlink()
    result = checkout.run("--coverage", "report")
    assert (result.returncode, result.stderr) == (
        2, "mobile e2e: cargo-llvm-cov is missing (cargo install cargo-llvm-cov)\n"
    )
    assert checkout.cargo("build") == checkout.cargo("test") == []


@pytest.mark.parametrize("color", ["always", "never", "auto"])
def test_the_color_setting_of_the_caller_does_not_hide_cargo_llvm_cov(checkout: Checkout, color: str) -> None:
    result = checkout.run("--coverage", "report", CARGO_TERM_COLOR=color)
    assert result.returncode == 0, result.stderr
    assert len(checkout.report()) == 1


def test_a_coverage_run_with_a_failed_show_env_stops_before_the_build(checkout: Checkout) -> None:
    result = checkout.run("--coverage", "report", SHOW_ENV_ERROR="error: no workspace")
    assert (result.returncode, result.stderr) == (
        2, "error: no workspace\nmobile e2e: cargo llvm-cov show-env failed\n"
    )
    assert checkout.cargo("build") == checkout.cargo("test") == []


def test_a_plain_run_needs_no_coverage_tool(checkout: Checkout) -> None:
    (checkout.bin / "cargo-llvm-cov").unlink()
    result = checkout.run()
    assert result.returncode == 0, result.stderr


def test_a_release_coverage_run_builds_tests_and_reads_the_release_build(checkout: Checkout) -> None:
    result = checkout.run("--profile", "release", "--coverage", "report")
    assert result.returncode == 0, result.stderr
    built = checkout.cov / "release"
    assert all("--release" in args for args, _ in checkout.cargo("build") + checkout.cargo("test"))
    assert {env["E2E_BIN_DIR"] for _, env in checkout.cargo("test")} == {str(built)}
    [(report, _)] = checkout.report()
    assert report[report.index("--release-dir") + 1] == str(built)


def test_a_failed_plain_run_is_exit_one(checkout: Checkout) -> None:
    result = checkout.run(FAILING_TEST="headless_e2e")
    assert result.returncode == 1
    assert "mobile e2e failed; its scratch directory is kept" in result.stderr


@pytest.mark.parametrize("coverage", [False, True])
def test_the_exit_trap_reaps_the_private_sessions_into_the_pool_under_coverage(checkout: Checkout, coverage: bool) -> None:
    session = checkout.root / "session-stand-in"
    session.write_text(f"#!{sys.executable}\n" + SESSION.format(log=str(checkout.log)))
    session.chmod(0o755)
    args = ("--coverage", "report") if coverage else ()
    result = checkout.run(*args, STAGE_SESSION=str(session), LIVE_DIR="the namespace")
    assert result.returncode == 0, result.stderr
    reaped = [(args, env) for tool, args, env in checkout.calls() if tool == "ngterm-session"]
    assert [args for args, _ in reaped] == [["list", "--short"], ["kill", "--force", "left"]]
    profile = f"{checkout.cov}/headless-e2e/headless-%4m.profraw" if coverage else None
    assert {env["LLVM_PROFILE_FILE"] for _, env in reaped} == {profile}


@pytest.mark.parametrize("failing", ["headless_e2e", "agent_hooks", "lifecycle", "e2e"])
def test_a_failed_test_still_runs_the_rest_and_reports(checkout: Checkout, failing: str) -> None:
    result = checkout.run("--coverage", "report", FAILING_TEST=failing)
    assert result.returncode == 1
    assert len(checkout.cargo("test")) == 3
    assert len(checkout.report()) == 1
    assert "mobile e2e: a test failed (the coverage report is written)\n" in result.stderr


def test_the_report_waits_for_a_left_process_to_write_its_profile(checkout: Checkout) -> None:
    result = checkout.run("--coverage", "report", LEFTOVER_SECONDS="1.5")
    assert result.returncode == 0, result.stderr
    [(_, report_env)] = checkout.report()
    assert "headless-late.profraw" in report_env["pool"]


def test_a_process_that_outlasts_the_wait_is_named_and_no_report_is_made(checkout: Checkout) -> None:
    pool = checkout.cov / "headless-e2e"
    result = checkout.run("--coverage", "report", LEFTOVER_SECONDS="60", MOBILE_E2E_WRITER_WAIT="1")
    leftover = int((pool / "leftover.pid").read_text())
    try:
        assert result.returncode == 2
        assert (
            "mobile e2e: processes of the run still run after 1s and would write into the profile pool; no report is "
            "read from it:\n"
        ) in result.stderr
        assert f"  {leftover} " in result.stderr
        assert checkout.report() == []
    finally:
        os.kill(leftover, signal.SIGKILL)


def test_no_report_is_exit_two(checkout: Checkout) -> None:
    result = checkout.run("--coverage", "report", REPORT_STATUS="2")
    assert result.returncode == 2
    assert "mobile e2e: no coverage report could be made from the run's profiles\n" in result.stderr


def test_a_failed_instrumented_build_runs_nothing(checkout: Checkout) -> None:
    result = checkout.run("--coverage", "report", BUILD_STATUS="101")
    assert result.returncode == 2
    assert result.stderr.endswith("mobile e2e: the instrumented build failed\n")
    assert checkout.cargo("test") == [] and checkout.report() == []


def test_a_python_without_tomllib_is_refused_before_cargo(checkout: Checkout) -> None:
    result = checkout.run(
        "--coverage", "report", WITHOUT_TOMLLIB="python3 python python3.13 python3.12 python3.11"
    )
    assert result.returncode == 2
    assert result.stderr == "mobile e2e: Python 3.11+ with tomllib is required for --coverage (set PYTHON)\n"
    assert checkout.cargo("build") == []


def test_the_python_override_makes_the_report(checkout: Checkout) -> None:
    override = checkout.tool("chosen-python", PYTHON)
    checkout.tool("python3", "exit 49\n", shell=True)
    result = checkout.run("--coverage", "report", PYTHON=str(override))
    assert result.returncode == 0, result.stderr
    assert [tool for tool, args, _ in checkout.calls() if tool.endswith("python") and args[0] == "-m"] == [
        "chosen-python"
    ]


@pytest.mark.parametrize("args", [("--coverage",), ("--coverage", ""), ("--profile", "fast"), ("--other",)])
def test_bad_arguments_are_a_usage_error(checkout: Checkout, args: tuple[str, ...]) -> None:
    result = checkout.run(*args)
    assert result.returncode == 1
    assert result.stderr == "usage: scripts/test-mobile-e2e.sh [--profile debug|release] [--coverage DIR]\n"
    assert checkout.calls() == []
