"""The file names of a stage and of a release package: portable ones only, with an index of the themes whose files have
another name (scripts/lib/native.sh). Each case runs the real functions or scripts over small trees."""

import shutil
import subprocess
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
INDEX = ".ngterm-theme-names"
RENAMED = {
    "Monet — Nymphéas": "Monet ___ Nymph__as",
    "Łowicz Kodra (Light)": "__owicz Kodra (Light)",
    "🇺🇸 U.S. Navy": "________ U.S. Navy",
    "Paper Crane: Midnight Ink": "Paper Crane_ Midnight Ink",
}
NOT_PORTABLE = ["Nymphéas", "a:b", "what?", "a|b", 'a"b', "a\\b", "dot.", "space ", "tab\there"]


def native(body: str, *args: Path | str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", "-c", f'set -euo pipefail\nsource "{REPO}/scripts/lib/native.sh"\n{body}', "bash", *map(str, args)],
        capture_output=True, text=True, encoding="utf-8", timeout=60, check=False,
    )


def themes_of(directory: Path, *names: str) -> Path:
    directory.mkdir(parents=True)
    for name in names:
        (directory / name).write_text(f"# {name}\n", encoding="utf-8")
    return directory


def index(themes: Path) -> dict[str, str]:
    lines = (themes / INDEX).read_text(encoding="utf-8").splitlines()
    return {theme: file for file, theme in (line.split("\t") for line in lines)}


def test_each_theme_keeps_its_content_and_its_name_in_the_index(tmp_path: Path) -> None:
    themes = themes_of(tmp_path / "themes", "Nord", *RENAMED)
    done = native('name_themes_portably "$1" && verify_portable_names "$1"', themes)
    assert done.returncode == 0, done.stderr
    assert index(themes) == RENAMED
    assert {path.name for path in themes.iterdir()} == {INDEX, "Nord", *RENAMED.values()}
    for theme, file in {**RENAMED, "Nord": "Nord"}.items():
        assert (themes / file).read_text(encoding="utf-8") == f"# {theme}\n"
        assert native('theme_file "$1" "$2"', themes, theme).stdout == f"{themes / file}\n"


def test_two_themes_never_share_a_file(tmp_path: Path) -> None:
    themes = themes_of(tmp_path / "themes", "caf__", "café", "cafè")
    done = native('name_themes_portably "$1"', themes)
    assert done.returncode == 0, done.stderr
    files = index(themes)
    assert set(files) == {"café", "cafè"}
    assert len({"caf__", *files.values()}) == 3
    for theme, file in files.items():
        assert (themes / file).read_text(encoding="utf-8") == f"# {theme}\n"
    assert (themes / "caf__").read_text(encoding="utf-8") == "# caf__\n"


@pytest.mark.parametrize("name", NOT_PORTABLE)
@pytest.mark.parametrize("kind", ["file", "directory"])
def test_a_name_that_is_not_portable_is_refused(tmp_path: Path, name: str, kind: str) -> None:
    tree = tmp_path / "tree"
    (tree / "share").mkdir(parents=True)
    (tree / "share/fine (1) - it's.txt").touch()
    assert native('verify_portable_names "$1"', tree).returncode == 0
    path = tree / "share" / name
    path.mkdir() if kind == "directory" else path.touch()
    done = native('verify_portable_names "$1"', tree)
    assert done.returncode != 0
    assert "is not portable" in done.stderr


# scripts/lib/native.sh for a stage of a prefix of the test: the real file, with the prefix's own checks passed
STAND_IN = f"""source "{REPO}/scripts/lib/native.sh"
ghostty_vt_prefix() {{ echo "$TEST_PREFIX"; }}
ghostty_vt_prefix_is_complete() {{ return 0; }}
verify_ghostty_resources() {{ return 0; }}
"""


@pytest.mark.parametrize(("theme", "portable"), [("Nord", True), ("Monet — Nymphéas", False)])
def test_a_stage_holds_portable_names_only(tmp_path: Path, theme: str, portable: bool) -> None:
    scripts = tmp_path / "scripts"
    (scripts / "lib").mkdir(parents=True)
    shutil.copy2(REPO / "scripts/stage.sh", scripts / "stage.sh")
    (scripts / "lib/native.sh").write_text(STAND_IN, encoding="utf-8")
    prefix = tmp_path / "prefix"
    themes_of(prefix / "share/ghostty/themes", theme)
    (prefix / "share/ghostty/shell-integration").mkdir()
    (prefix / "share/terminfo").mkdir()
    done = native(
        'TEST_PREFIX="$1" CARGO_TARGET_DIR="$2" "$3" "$4"',
        prefix, tmp_path / "target", scripts / "stage.sh", tmp_path / "stage",
    )
    assert (done.returncode == 0) is portable, done.stderr
    assert ("is not portable" in done.stderr) is not portable
