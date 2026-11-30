"""Write packaging/linux/nfpm.yaml with the environment's PACKAGE_* values for one architecture.

Usage: python3 scripts/render-nfpm-config.py SOURCE TARGET
"""

from __future__ import annotations

import os
from pathlib import Path
import sys

# Arch Linux ARM packages no Ghostty.
ARCH_LINUX_ONLY = "      - ghostty-terminfo\n"


def render(text: str) -> str:
    text = os.path.expandvars(text)
    if os.environ["PACKAGE_ARCH"] != "amd64":
        if ARCH_LINUX_ONLY not in text:
            raise SystemExit(f"nfpm config has no {ARCH_LINUX_ONLY.strip()!r} to drop")
        text = text.replace(ARCH_LINUX_ONLY, "")
    return text


def main() -> None:
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    source, target = map(Path, sys.argv[1:])
    target.write_text(render(source.read_text()))


if __name__ == "__main__":
    main()
