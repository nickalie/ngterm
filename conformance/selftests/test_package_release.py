"""scripts/package-release.sh makes no package of a test build, nor of a stage with a name that is not portable."""

import os
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts/package-release.sh"


def release_stage(tmp_path: Path, identity: str) -> Path:
    stage = tmp_path / "stage"
    for name in ("ngterm", "ngtermctl", "ngterm-session", "ngterm-headless", "ngterm-web"):
        (stage / "bin" / name).parent.mkdir(parents=True, exist_ok=True)
        (stage / "bin" / name).touch()
    (stage / "share/ngterm").mkdir(parents=True)
    (stage / "share/ngterm/app-BUILD").write_text(identity)
    return stage


def package(stage: Path, tmp_path: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [SCRIPT, stage, "0.2.0", tmp_path / "dist"],
        env={**os.environ, "NGTERM_VENDOR": str(tmp_path / "vendor")}, capture_output=True, text=True, check=False,
    )


@pytest.mark.parametrize(("identity", "message"), [
    ("0.2.0\nc0ffee\n", "run scripts/fetch-fonts.sh first"),  # past the identity checks
    ("0.2.0\nc0ffee\ne2e-feed\n", "the staged ngterm is a test build"),
    ("0.1.0\nc0ffee\n", "staged version does not match 0.2.0"),
])
def test_only_a_stage_of_the_release_is_packaged(tmp_path: Path, identity: str, message: str) -> None:
    result = package(release_stage(tmp_path, identity), tmp_path)
    assert result.returncode != 0 and message in result.stderr
    assert not list((tmp_path / "dist").iterdir())


def test_a_stage_with_a_name_that_is_not_portable_is_not_packaged(tmp_path: Path) -> None:
    stage = release_stage(tmp_path, "0.2.0\nc0ffee\n")
    (stage / "share/ghostty/themes").mkdir(parents=True)
    (stage / "share/ghostty/themes/Monet — Nymphéas").touch()
    result = package(stage, tmp_path)
    assert result.returncode != 0
    assert "portable file names only" in result.stderr
    assert not list((tmp_path / "dist").iterdir())
