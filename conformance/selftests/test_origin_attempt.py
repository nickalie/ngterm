"""`tools/origin_attempt.py`: which attempt of the Windows viewer's job judges the run."""

import importlib.util
from pathlib import Path

import pytest

TOOL = Path(__file__).resolve().parents[1] / "tools" / "origin_attempt.py"
spec = importlib.util.spec_from_file_location("origin_attempt", TOOL)
origin_attempt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(origin_attempt)


Attempts = tuple[tuple[int, int], ...]


def _attempts(root: Path, began: Attempts, reported: Attempts) -> Path:
    """The directory that download-artifact fills: an artifact that is alone has no directory of its own."""
    for run, number in began:
        alone = len(began) + len(reported) == 1
        marker = root if alone else root / f"windows-origin-began-{run}-{number}"
        marker.mkdir(exist_ok=True)
        (marker / f"began-{run}-{number}").touch()
    for run, number in reported:
        report = root / f"windows-origin-report-{run}-{number}"
        report.mkdir()
        (report / "nodeids.jsonl").write_text("{}\n")
    return root


@pytest.mark.parametrize(
    ("attempts", "chosen"),
    [
        (((1, 1),), "1-1"),
        (((1, 2),), "1-2"),
        (((1, 1), (1, 2)), "1-1"),
        (((1, 2), (1, 3)), "1-2"),
        pytest.param(((1, 1), (2, 2)), "2-2", id="a-re-run-replaces-the-earlier-report"),
        pytest.param(((9, 1), (10, 2), (10, 3)), "10-2", id="run-attempts-compare-as-numbers"),
    ],
)
def test_the_first_attempt_that_began_its_tests_judges_the_run(tmp_path: Path, capsys, attempts, chosen) -> None:
    assert origin_attempt.main([str(_attempts(tmp_path, attempts, attempts))]) == 0
    assert capsys.readouterr().out == f"{tmp_path / f'windows-origin-report-{chosen}'}\n"


@pytest.mark.parametrize(
    ("began", "reported", "lost"),
    [
        pytest.param(((1, 1),), (), "attempt 1 of run attempt 1", id="its-marker-is-the-only-artifact"),
        pytest.param(((1, 1), (1, 2)), ((1, 2),), "attempt 1 of run attempt 1", id="a-later-attempt-is-green"),
        pytest.param(((1, 2), (2, 2)), ((1, 2),), "attempt 2 of run attempt 2", id="an-earlier-run-is-green"),
    ],
)
def test_no_other_report_hides_an_attempt_that_left_none(tmp_path: Path, capsys, began, reported, lost) -> None:
    assert origin_attempt.main([str(_attempts(tmp_path, began, reported))]) == 2
    assert f"{lost} began its tests and left no report" in capsys.readouterr().err


def test_a_run_with_no_setup_is_red_and_says_that_no_test_ran(tmp_path: Path, capsys) -> None:
    assert origin_attempt.main([str(_attempts(tmp_path, (), ()))]) == 2
    assert "no test ran" in capsys.readouterr().err
