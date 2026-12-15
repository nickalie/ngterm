"""scripts/gen-wpe-bindings.sh --print-key, the key of CI's cache of the bindings' inputs and gir. Each case runs the
real script over a copy of the scripts, pins and gir patches; nothing is fetched."""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[2]
SCRIPT = "scripts/gen-wpe-bindings.sh"
PATCH = "build/patches/gir/0001-version-from-env.patch"


@pytest.fixture
def checkout(tmp_path: Path) -> Path:
    root = tmp_path / "repo"
    for name in (SCRIPT, "scripts/lib/native.sh", "scripts/lib/pinned-fetch.sh", "build/pins.env", PATCH):
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(REPO / name, root / name)
    return root


def print_key(checkout: Path) -> str:
    env = {name: value for name, value in os.environ.items() if not name.startswith("NGTERM_")}
    env["NGTERM_VENDOR"] = str(checkout.parent / "vendor")
    result = subprocess.run(
        ["bash", str(checkout / SCRIPT), "--print-key"], env=env, capture_output=True, text=True, timeout=60, check=False
    )
    assert result.returncode == 0, result.stderr
    return result.stdout


def change_pin(checkout: Path, name: str) -> None:
    pins = checkout / "build/pins.env"
    old = pins.read_text()
    new = old.replace(f'\n{name}="', f'\n{name}="changed')
    assert new != old, f"{name} is not in build/pins.env"
    pins.write_text(new)


@pytest.mark.parametrize("pin", ["GIR_SHA256", "GIR_FILES_SHA256", "GIR_SOUP_SHA256", "WPE_ARCH_PACKAGE_SHA256"])
def test_key_changes_with_the_pin_of_each_input(checkout: Path, pin: str) -> None:
    old = print_key(checkout)
    change_pin(checkout, pin)
    assert print_key(checkout) != old


def test_key_changes_with_a_gir_patch(checkout: Path) -> None:
    old = print_key(checkout)
    with (checkout / PATCH).open("a") as patch:
        patch.write("# changed\n")
    assert print_key(checkout) != old


def test_key_stays_when_the_pin_of_another_dependency_changes(checkout: Path) -> None:
    old = print_key(checkout)
    change_pin(checkout, "WESTON_SHA256")
    assert print_key(checkout) == old
