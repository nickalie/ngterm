#!/usr/bin/env python3
"""Check that no bash script expands an array that can be empty in a way that macOS's bash refuses.

Why: /bin/bash on macOS is 3.2. Before 4.4, bash calls an empty array unset, so `"${NAME[@]}"` under `set -u` stops the
script with "NAME[@]: unbound variable". Linux has a newer bash, so nothing there shows the fault.

The check reads each bash script of the repository that sets `-u`, and scripts/lib/, whose callers set it. In these it
looks at each array that starts empty (`NAME=()`), in the same file or as a global of scripts/lib/. An expansion of
such an array needs the form `${NAME[@]+"${NAME[@]}"}`, or a test of `${#NAME[@]}` on the same line or above it.
NEVER_EMPTY names the arrays that always have an element where the script expands them, OTHER_HOSTS the scripts that
no Mac runs.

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
    "scripts/test-android-e2e.sh": "Linux",
    "scripts/test-apt-install.sh": "Linux",
    "scripts/test-mobile-e2e.sh": "Linux",
}

NEVER_EMPTY = {
    (".githooks/pre-commit", "packages"): "the workspace has packages",
    ("scripts/build-android.sh", "BUILD"): "has_task found a task in it",
    ("scripts/build-android.sh", "CLEAN"): "has_task found a task in it",
    ("scripts/build-ios.sh", "LINT_ANALYZE_FAILED"): "lint_analyze failed, and it names what failed",
    ("scripts/build-ios.sh", "analyzed"): "it gets the lines of a text that is not empty",
    ("scripts/build-ios.sh", "compiled"): "the app has Swift sources",
    ("scripts/build-ios.sh", "signing"): "both branches set it",
    ("scripts/build-ios.sh", "sources"): "the app has Swift sources",
    ("scripts/build-ios.sh", "xcframework_args"): "IOS_TARGETS is a list of constants",
    ("scripts/setup-android.sh", "candidates"): "it gets constant paths",
    ("scripts/sign-macos.sh", "NOTARY"): "set before notarize=true, and only then used",
    ("scripts/sign-macos.sh", "submissions"): "each architecture adds its files when notarize is true",
    ("scripts/test-ios-e2e.sh", "EXPANDED"): "TESTS has a default, and each test adds an element",
}

STARTS_EMPTY = re.compile(r"(?:^|[\s;])(\w+)=\(\)")
GLOBAL_STARTS_EMPTY = re.compile(r"^(\w+)=\(\)", re.MULTILINE)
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
        counted = set()
        for number, line in enumerate(text.splitlines(), 1):
            if line.lstrip().startswith("#"):
                continue
            counted |= set(re.findall(r"\$\{#(\w+)\[[@*]\]\}", line))
            guarded = set(re.findall(r"\$\{(\w+)\[[@*]\]\+", line))
            for name in EXPANSION.findall(line):
                if name in empty - counted - guarded and (path, number, name) not in found:
                    found.append((path, number, name))
    return found


def repository_scripts():
    listed = subprocess.run(["git", "ls-files", "-z"], cwd=ROOT, check=True, capture_output=True, text=True).stdout
    scripts = {}
    for path in filter(None, listed.split("\0")):
        if not (path.endswith(".sh") or path.startswith(".githooks/")) or path in OTHER_HOSTS:
            continue
        text = (ROOT / path).read_text()
        if BASH.match(text):
            scripts[path] = text
    return scripts


def check():
    found = findings(repository_scripts())
    faults = [entry for entry in found if (entry[0], entry[2]) not in NEVER_EMPTY]
    for path, number, name in faults:
        print(f'{path}:{number}: bash 3.2 stops at ${{{name}[@]}} when the array is empty: '
              f'write ${{{name}[@]+"${{{name}[@]}}"}}', file=sys.stderr)
    unused = NEVER_EMPTY.keys() - {(path, name) for path, _, name in found}
    for path, name in sorted(unused):
        print(f"scripts/check-empty-arrays.py: NEVER_EMPTY has {name} of {path}, which needs no entry", file=sys.stderr)
    return 1 if faults or unused else 0


def self_test():
    strict = "#!/usr/bin/env bash\nset -euo pipefail\n"
    cases = [
        ("a bare expansion", 'a=()\nrun "${a[@]}"\n', ["a"]),
        ("a bare expansion as one word", 'a=()\necho "${a[*]}"\n', ["a"]),
        ("a local array", 'f() {\n  local b=1 a=()\n  run "${a[@]}"\n}\n', ["a"]),
        ("the guarded form", 'a=()\nrun ${a[@]+"${a[@]}"}\n', []),
        ("a guarded array beside a bare one", 'a=()\nb=()\nrun ${a[@]+"${a[@]}"} "${b[@]}"\n', ["b"]),
        ("a count on the same line", 'a=()\n((${#a[@]} == 0)) || run "${a[@]}"\n', []),
        ("a count above", 'a=()\nif ((${#a[@]})); then\n  run "${a[@]}"\nfi\n', []),
        ("a count of a different array", 'a=()\nb=()\n((${#b[@]}))\nrun "${a[@]}"\n', ["a"]),
        ("a count below", 'a=()\nrun "${a[@]}"\n((${#a[@]}))\n', ["a"]),
        ("an array with elements", 'a=(x)\nrun "${a[@]}"\n', []),
        ("a comment", 'a=()\n# run "${a[@]}"\n', []),
        ("a global of a library", 'run "${shared[@]}"\n', ["shared"]),
        ("the name of a library's local", 'own=("$@")\nrun "${own[@]}"\n', []),
    ]
    library = {"scripts/lib/x.sh": "# shellcheck shell=bash\nshared=()\nf() {\n  local own=()\n}\n"}
    for label, body, expected in cases:
        names = [name for _, _, name in findings({**library, "scripts/x.sh": strict + body})]
        assert names == expected, f"{label}: {names}, not {expected}"
    assert not findings({"scripts/x.sh": '#!/usr/bin/env bash\na=()\nrun "${a[@]}"\n'}), "a script without set -u"
    assert findings({"scripts/lib/x.sh": 'a=()\nrun "${a[@]}"\n'}) == [("scripts/lib/x.sh", 2, "a")]
    print("check-empty-arrays: self-test passed")
    return 0


def main(argv):
    if argv == ["--self-test"]:
        return self_test()
    if argv:
        print("usage: scripts/check-empty-arrays.py [--self-test]", file=sys.stderr)
        return 2
    return check()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
