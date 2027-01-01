#!/usr/bin/env python3
"""Check that no bash script expands an array that can be empty in a way that macOS's bash refuses.

Why: /bin/bash on macOS is 3.2. Before 4.4, bash calls an empty array unset, so `"${NAME[@]}"` under `set -u` stops the
script with "NAME[@]: unbound variable". Linux has a newer bash, so nothing there shows the fault.

The check reads each bash script of the repository that sets `-u`, and scripts/lib/, whose callers set it. An array that
starts empty (`NAME=()` or `NAME=("$@")`), in the same file or as a global of scripts/lib/, always needs the form
`${NAME[@]+"${NAME[@]}"}`, or `${NAME[*]-}` in a string. The form is necessary below a test of `${#NAME[@]}` too: the
check does not try to prove that an array has an element. OTHER_HOSTS names the scripts that no Mac runs.

Usage: scripts/check-empty-arrays.py [--self-test]
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIBRARY = "scripts/lib/"

OTHER_HOSTS = {
    "conformance/tools/run-linux.sh": "Linux",
    "conformance/tools/run-windows.sh": "Git Bash on Windows",
    "scripts/apt-install.sh": "Linux",
    "scripts/test-android-e2e.sh": "Linux",
    "scripts/test-apt-install.sh": "Linux",
    "scripts/test-mobile-e2e.sh": "Linux",
}

STARTS_EMPTY = re.compile(r'(?:^|[\s;])(\w+)=\((?:"\$@")?\)')
GLOBAL_STARTS_EMPTY = re.compile(r'^(\w+)=\((?:"\$@")?\)', re.MULTILINE)
GUARDED = re.compile(r'\$\{(\w+)\[([@*])\]\+"\$\{\1\[\2\]\}"\}')
EXPANSION = re.compile(r"\$\{(\w+)\[[@*]\]\}")
NOUNSET = re.compile(r"^\s*set -\w*u", re.MULTILINE)
BASH = re.compile(r"#!.*\bbash\b|# shellcheck shell=bash")


def findings(scripts):
    """(path, line number, array) of each expansion that bash 3.2 can refuse, of the {path: text} `scripts`."""
    libraries = [text for path, text in scripts.items() if path.startswith(LIBRARY)]
    shared = {name for text in libraries for name in GLOBAL_STARTS_EMPTY.findall(text)}
    found = []
    for path, text in scripts.items():
        if not (path.startswith(LIBRARY) or NOUNSET.search(text)):
            continue
        empty = shared | set(STARTS_EMPTY.findall(text))
        for number, line in enumerate(text.splitlines(), 1):
            if not line.lstrip().startswith("#"):
                bare = dict.fromkeys(EXPANSION.findall(GUARDED.sub("", line)))
                found += [(path, number, name) for name in bare if name in empty]
    return found


def repository_scripts():
    listed = subprocess.check_output(["git", "ls-files", "*.sh", ".githooks/"], cwd=ROOT, text=True).splitlines()
    texts = {path: (ROOT / path).read_text() for path in listed if path not in OTHER_HOSTS}
    return {path: text for path, text in texts.items() if BASH.match(text)}


def check():
    faults = findings(repository_scripts())
    for path, number, name in faults:
        print(f'{path}:{number}: bash 3.2 stops at an empty {name}: write ${{{name}[@]+"${{{name}[@]}}"}}, '
              f'or ${{{name}[*]-}} in a string', file=sys.stderr)
    return 1 if faults else 0


def self_test():
    strict = "#!/usr/bin/env bash\nset -euo pipefail\n"
    cases = [
        ("a bare expansion", 'a=()\nrun "${a[@]}"\n', ["a"]),
        ("a bare expansion in a string", 'a=()\necho "of ${a[*]}"\n', ["a"]),
        ("a local array", 'f() {\n  local b=1 a=()\n  run "${a[@]}"\n}\n', ["a"]),
        ("the arguments", 'a=("$@")\nrun "${a[@]}"\n', ["a"]),
        ("the guarded form", 'a=()\nrun ${a[@]+"${a[@]}"}\n', []),
        ("the form in a string", 'a=()\necho "of ${a[*]-}"\n', []),
        ("a guarded array beside a bare one", 'a=()\nb=()\nrun ${a[@]+"${a[@]}"} "${b[@]}"\n', ["b"]),
        ("a guard of a different array", 'a=()\nrun ${b[@]+"${a[@]}"}\n', ["a"]),
        ("below a count", 'a=()\n((${#a[@]})) || exit 0\nrun "${a[@]}"\n', ["a"]),
        ("an array with elements", 'a=(x)\nrun "${a[@]}"\n', []),
        ("a comment", 'a=()\n# run "${a[@]}"\n', []),
        ("a global of a library", 'run "${shared[@]}"\n', ["shared"]),
        ("the name of a library's local", 'own=(x)\nrun "${own[@]}"\n', []),
    ]
    library = {"scripts/lib/x.sh": "# shellcheck shell=bash\nshared=()\nf() {\n  local own=()\n}\n"}
    for label, body, expected in cases:
        names = [name for _, _, name in findings({**library, "scripts/x.sh": strict + body})]
        assert names == expected, f"{label}: {names}, not {expected}"
    assert not findings({"scripts/x.sh": '#!/usr/bin/env bash\na=()\nrun "${a[@]}"\n'}), "a script without set -u"
    assert findings({"scripts/lib/x.sh": 'a=()\nrun "${a[@]}"\n'}) == [("scripts/lib/x.sh", 2, "a")]
    print("check-empty-arrays: self-test passed")
    return 0


if __name__ == "__main__":
    sys.exit(self_test() if sys.argv[1:] == ["--self-test"] else check())
