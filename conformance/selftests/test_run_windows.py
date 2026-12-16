"""run-windows.sh on Linux, with stand-ins for Git Bash's uname and cygpath and for the WebView2 warm-up: what it gives
pytest, not the Windows app."""

import json
import os
import shutil
import signal
import subprocess
import sys
from pathlib import Path

import pytest
from sleeper import install_sleeper

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-ins are POSIX shell scripts")

SCRIPT = Path(__file__).parents[1] / "tools" / "run-windows.sh"
REPO = SCRIPT.parents[2]
PROBE_ID = "tests/protocol/test_probe.py::test_probe"
OTHER_ID = "tests/protocol/test_other.py::test_other"

UNAME = """#!/bin/sh
echo MINGW64_NT-10.0-26100
"""

# As Git Bash's cygpath, -u turns a drive (C:\, here CYGPATH_DRIVE) and backslashes into a POSIX path, -ua makes it
# absolute, and -w keeps a POSIX path (pytest on Linux reads it). A node id is not a path: the real one mangles it.
CYGPATH = r"""#!/bin/sh
case "$2" in
    *::* | *[[]*) echo "cygpath stand-in: not a path: $2" >&2; exit 1 ;;
esac
case "$1" in
    -u) printf '%s\n' "$2" | sed 's|^[A-Za-z]:\\|'"$CYGPATH_DRIVE"'/|' | tr '\\' / ;;
    -ua) realpath -m -- "$2" ;;
    -w) printf '%s\n' "$2" ;;
    *) echo "cygpath stand-in: $*" >&2; exit 2 ;;
esac
"""

# The warm-up opens a web page in the app: it passes here, and the suite's python is this one.
PYTHON = f"""#!/bin/sh
case "$1" in
    *warm_webview2.py) exit 0 ;;
esac
exec {sys.executable} "$@"
"""

PARAM_TEST = """
import pytest

@pytest.mark.parametrize("name", ["one", "two"])
def test_case(name):
    pass
"""


@pytest.fixture
def layers(tmp_path: Path) -> Path:
    tests = tmp_path / "tests"
    (tests / "protocol").mkdir(parents=True)
    (tests / "cli").mkdir()
    for name in ("catalog.yaml", "ui-ids.yaml"):
        shutil.copy2(SCRIPT.parents[1] / name, tmp_path / name)
    (tests / "protocol" / "test_probe.py").write_text("def test_probe():\n    pass\n")
    (tests / "protocol" / "test_other.py").write_text("def test_other():\n    assert False, 'red by design'\n")
    (tests / "protocol" / "test_param.py").write_text(PARAM_TEST)
    (tests / "cli" / "test_cli.py").write_text("def test_cli():\n    assert False, 'red by design'\n")
    return tests


@pytest.fixture
def git_bash(tmp_path: Path) -> Path:
    directory = tmp_path / "git-bash"
    directory.mkdir()
    for name, text in (("uname", UNAME), ("cygpath", CYGPATH), ("python", PYTHON)):
        (directory / name).write_text(text)
        (directory / name).chmod(0o755)
    return directory


def run(
    tmp_path: Path,
    git_bash: Path,
    layers: Path,
    *args: str,
    cwd: Path = REPO,
    runner_temp: Path | None = None,
    **extra: str,
) -> tuple[subprocess.CompletedProcess[str], str, list[str]]:
    """Runs with the red OTHER_ID listed, on a hosted runner when `runner_temp` is given, with `extra` in the
    environment. The tests take no app, but its --bin names the rootdir, as on Windows; it carries the profile
    runtime's marker, as a coverage build has."""
    stage = tmp_path / "stage"
    (stage / "bin").mkdir(parents=True, exist_ok=True)
    (stage / "bin" / "ngterm.exe").write_text("#!/bin/sh\nexit 1\n# LLVM Profile Error\n")
    (stage / "bin" / "ngterm.exe").chmod(0o755)
    listed = tmp_path / "rust-passing-windows.txt"
    listed.write_text(f"# ids the build passes\n{OTHER_ID}\n{PROBE_ID}\n")
    (tmp_path / "temp").mkdir(exist_ok=True)
    out = tmp_path / "report"
    env = {key: value for key, value in os.environ.items() if not key.startswith(("NGTERM_", "AGTERM_"))}
    env.pop("PYTHONPATH", None)
    env.pop("GITHUB_STEP_SUMMARY", None)
    env.pop("RUNNER_TEMP", None)
    if runner_temp is not None:
        env["RUNNER_TEMP"] = str(runner_temp)
    env.update(
        PATH=f"{git_bash}{os.pathsep}{os.environ['PATH']}",
        PYTHON=str(git_bash / "python"),
        TEMP=str(tmp_path / "temp"),
        CYGPATH_DRIVE=str(tmp_path),
        **extra,
    )
    completed = subprocess.run(
        [str(SCRIPT), "--stage", str(stage), "--tests", str(layers), "--ratchet", str(listed), "--out", str(out), *args],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    report = out / "report.md"
    nodeids = out / "nodeids.jsonl"
    records = [json.loads(line) for line in nodeids.read_text().splitlines()] if nodeids.exists() else []
    ran = sorted(record["nodeid"] for record in records if record["kind"] == "test")
    return completed, report.read_text() if report.exists() else "", ran


def test_without_a_selector_every_layer_runs(tmp_path: Path, git_bash: Path, layers: Path) -> None:
    completed, report, ran = run(tmp_path, git_bash, layers)
    assert completed.returncode == 1, completed.stdout + completed.stderr
    assert "- mode: full" in report
    assert "- layers: protocol cli" in report
    assert ran == [
        "tests/cli/test_cli.py::test_cli",
        OTHER_ID,
        "tests/protocol/test_param.py::test_case[one]",
        "tests/protocol/test_param.py::test_case[two]",
        PROBE_ID,
    ]


@pytest.mark.parametrize(
    ("selector", "where", "selected"),
    [
        (PROBE_ID, "repo", [PROBE_ID]),
        (f"conformance/{PROBE_ID}", "repo", [PROBE_ID]),
        (f"./{PROBE_ID}", "repo", [PROBE_ID]),
        ("conformance\\tests\\protocol\\test_probe.py::test_probe", "repo", [PROBE_ID]),
        ("tests/protocol/test_param.py::test_case[one]", "repo", ["tests/protocol/test_param.py::test_case[one]"]),
        ("protocol/test_probe.py::test_probe", "tests", [PROBE_ID]),
        ("protocol\\test_probe.py", "tests", [PROBE_ID]),
        ("tests/protocol/test_probe.py", "absolute", [PROBE_ID]),
        ("C:\\tests\\protocol\\test_param.py::test_case[two]", "repo", ["tests/protocol/test_param.py::test_case[two]"]),
    ],
)
def test_a_node_id_after_the_separator_runs_only_that_node(
    tmp_path: Path, git_bash: Path, layers: Path, selector: str, where: str, selected: list[str]
) -> None:
    """The red listed OTHER_ID is not run and not judged: the run holds."""
    cwd = layers if where == "tests" else REPO
    if where == "absolute":
        selector = str(layers.parent / selector)
    completed, report, ran = run(tmp_path, git_bash, layers, "--", selector, cwd=cwd)
    assert completed.returncode == 0, completed.stdout + completed.stderr
    assert ran == selected
    assert "- mode: partial, the tests that `-- " in report


def test_a_node_id_and_k_narrow_together_and_a_value_stays_its_options(
    tmp_path: Path, git_bash: Path, layers: Path
) -> None:
    completed, report, ran = run(
        tmp_path, git_bash, layers, "--", "--deselect", OTHER_ID, "tests/protocol/test_param.py", "-k", "two"
    )
    assert completed.returncode == 0, completed.stdout + completed.stderr
    assert ran == ["tests/protocol/test_param.py::test_case[two]"]
    assert "- mode: partial" in report


def test_k_alone_keeps_the_layers(tmp_path: Path, git_bash: Path, layers: Path) -> None:
    completed, report, ran = run(tmp_path, git_bash, layers, "--", "-k", "probe or cli")
    assert completed.returncode == 0, completed.stdout + completed.stderr
    assert ran == ["tests/cli/test_cli.py::test_cli", PROBE_ID]
    assert "- mode: partial" in report


@pytest.mark.parametrize(
    ("args", "message"),
    [
        (("--", "tests/protcol/test_probe.py::test_probe"), "no test path tests/protcol/test_probe.py"),
        (("--ratchet-only", "--", PROBE_ID), "--ratchet-only takes its extra node ids and paths with --also"),
    ],
)
def test_a_selector_that_cannot_work_exits_2_before_anything_runs(
    tmp_path: Path, git_bash: Path, layers: Path, args: tuple[str, ...], message: str
) -> None:
    completed, report, ran = run(tmp_path, git_bash, layers, *args)
    assert completed.returncode == 2, completed.stdout + completed.stderr
    assert message in completed.stderr
    assert report == "" and ran == []


@pytest.mark.parametrize("hosted", [True, False])
def test_the_instance_roots_parent_is_on_the_runners_work_disk_else_in_temp(
    tmp_path: Path, git_bash: Path, layers: Path, hosted: bool
) -> None:
    """On a hosted runner %TEMP% is on the system disk, where an fsync can stall a quit's save for seconds."""
    recorded = tmp_path / "conformance-tmp"
    (layers / "protocol" / "test_tmp.py").write_text(
        f"import os\n\ndef test_tmp():\n    open({str(recorded)!r}, 'w').write(os.environ['CONFORMANCE_TMP'])\n"
    )
    work = tmp_path / "work"
    work.mkdir()
    completed, _, ran = run(
        tmp_path, git_bash, layers, "--", "tests/protocol/test_tmp.py", runner_temp=work if hosted else None
    )
    assert completed.returncode == 0, completed.stdout + completed.stderr
    assert ran == ["tests/protocol/test_tmp.py::test_tmp"]
    parent = Path(recorded.read_text())
    assert parent.parent == (work if hosted else tmp_path / "temp")
    assert parent.name.startswith("agt-run-")


# A test that leaves a process of the build running past the suite, as the live sessions' server or a quit still
# saving can: a real program under the server's name, instrumented, its pid in LEFT_PID.
WRITER_LEAVING_TEST = """
import json, os, subprocess

def test_probe():
    writer = subprocess.Popen(
        json.loads(os.environ["LEFT_COMMAND"]),
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
    )
    open(os.environ["LEFT_PID"], "w").write(str(writer.pid))
"""


def leave_a_writer(tmp_path: Path, layers: Path, seconds: int) -> dict[str, str]:
    """The environment of a coverage run whose probe leaves the stage's instrumented `ngterm-session.exe` for
    `seconds`."""
    writer = tmp_path / "stage" / "bin" / "ngterm-session.exe"
    writer.parent.mkdir(parents=True)
    command = install_sleeper(writer)
    with open(writer, "ab") as sink:
        sink.write(b"\n# LLVM Profile Error\n")
    (layers / "protocol" / "test_probe.py").write_text(WRITER_LEAVING_TEST)
    return {
        "LEFT_WRITER": str(writer),
        "LEFT_COMMAND": json.dumps([*command, str(seconds)]),
        "LEFT_PID": str(tmp_path / "left.pid"),
        "CARGO_TARGET_DIR": str(tmp_path / "target"),
    }


def end_the_writer(tmp_path: Path) -> bool:
    """Ends the left writer; whether it was still running."""
    pid = int((tmp_path / "left.pid").read_text())
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return False
    return True


@pytest.mark.skipif(not Path("/proc/self/exe").exists(), reason="the writer is an ELF copy, read in /proc")
def test_a_coverage_report_is_not_read_while_a_process_of_the_build_still_runs(
    tmp_path: Path, git_bash: Path, layers: Path
) -> None:
    extra = leave_a_writer(tmp_path, layers, 60)
    try:
        completed, report, _ = run(
            tmp_path, git_bash, layers, "--coverage", "--", PROBE_ID, CONFORMANCE_WRITER_WAIT="1", **extra
        )
        pid = int((tmp_path / "left.pid").read_text())
        assert completed.returncode == 2, completed.stdout + completed.stderr
        assert "processes of the build still run after 1s and would write into the profile pool" in completed.stderr
        assert f"  {pid} {extra['LEFT_WRITER']}" in completed.stderr.splitlines()
        assert "no report: processes of the build still run after 1s" in report
        assert not (tmp_path / "report" / "coverage").exists()
    finally:
        assert end_the_writer(tmp_path), "the writer ended before the run named it"


@pytest.mark.skipif(not Path("/proc/self/exe").exists(), reason="the writer is an ELF copy, read in /proc")
def test_a_coverage_report_waits_until_the_last_process_of_the_build_ends(
    tmp_path: Path, git_bash: Path, layers: Path
) -> None:
    extra = leave_a_writer(tmp_path, layers, 4)
    try:
        completed, report, _ = run(
            tmp_path, git_bash, layers, "--coverage", "--", PROBE_ID, CONFORMANCE_WRITER_WAIT="60", **extra
        )
    finally:
        running_after = end_the_writer(tmp_path)
    assert not running_after, "the report was read while the writer still ran"
    # the report was read once the writer ended: here it finds no profile, as the probe's writer writes none
    assert "would write into the profile pool" not in completed.stderr
    assert "no report: no `conformance` profiles in" in report, completed.stdout + completed.stderr


def test_help_prints_the_whole_header(git_bash: Path) -> None:
    env = {**os.environ, "PATH": f"{git_bash}{os.pathsep}{os.environ['PATH']}"}
    help_text = subprocess.run([str(SCRIPT), "--help"], capture_output=True, text=True, check=True, env=env).stdout
    lines = help_text.splitlines()
    assert lines[0].startswith("The Windows counterpart of run-linux.sh")
    assert lines[-1] == "runner or a VM runs it."
    assert "set -euo pipefail" not in help_text
