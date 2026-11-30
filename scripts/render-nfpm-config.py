"""Write packaging/linux/nfpm.yaml with the environment's PACKAGE_* values for one architecture.

Usage: python3 scripts/render-nfpm-config.py SOURCE TARGET
"""

from __future__ import annotations

import os
from pathlib import Path
import re
import sys

# Arch Linux ARM packages no Ghostty: there, system-terminfo.sh copies the entry instead.
ARCH_LINUX_ONLY = "      - ghostty-terminfo\n"


def render(text: str, environ: dict[str, str]) -> str:
    text = re.sub(r"\$\{(\w+)\}|\$(\w+)", lambda m: environ.get(m[1] or m[2], m[0]), text)
    if environ["PACKAGE_ARCH"] != "amd64":
        if ARCH_LINUX_ONLY not in text:
            raise SystemExit(f"nfpm config has no {ARCH_LINUX_ONLY.strip()!r} to drop")
        text = text.replace(ARCH_LINUX_ONLY, "")
    return text


def main() -> None:
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    source, target = map(Path, sys.argv[1:])
    target.write_text(render(source.read_text(), dict(os.environ)))


if __name__ == "__main__":
    main()
