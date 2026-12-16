"""`tools/origin_attempt.py`: which attempt of the Windows viewer's job judges the run."""

import importlib.util
from pathlib import Path

import pytest

TOOL = Path(__file__).resolve().parents[1] / "tools" / "origin_attempt.py"
spec = importlib.util.spec_from_file_location("origin_attempt", TOOL)
origin_attempt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(origin_attempt)


def _attempts(root: Path, began: tuple[int, ...], reported: tuple[int, ...]) -> Path:
    for number in began:
        (root / f"windows-origin-began-{number}").mkdir()
    for number in reported:
        report = root / f"windows-origin-report-{number}"
        report.mkdir()
        (report / "nodeids.jsonl").write_text("{}\n")
    return root


@pytest.mark.parametrize(
    ("began", "reported", "chosen"), [((1,), (1,), 1), ((2,), (2,), 2), ((1, 2), (1, 2), 1), ((2, 3), (2, 3), 2)]
)
def test_the_first_attempt_that_began_its_tests_judges_the_run(tmp_path: Path, capsys, began, reported, chosen) -> None:
    assert origin_attempt.main([str(_attempts(tmp_path, began, reported))]) == 0
    assert capsys.readouterr().out == f"{tmp_path / f'windows-origin-report-{chosen}'}\n"


def test_a_later_green_attempt_does_not_hide_one_that_left_no_report(tmp_path: Path, capsys) -> None:
    assert origin_attempt.main([str(_attempts(tmp_path, (1, 2), (2,)))]) == 2
    assert "attempt 1 began its tests and left no report" in capsys.readouterr().err


def test_a_run_with_no_setup_is_red_and_says_that_no_test_ran(tmp_path: Path, capsys) -> None:
    assert origin_attempt.main([str(_attempts(tmp_path, (), ()))]) == 2
    assert "no test ran" in capsys.readouterr().err
