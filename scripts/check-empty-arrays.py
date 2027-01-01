#!/usr/bin/env python3
"""Check that no bash script expands an array that can be empty in a way that macOS's bash refuses.

Why: /bin/bash on macOS is 3.2. Before 4.4, bash calls an empty array unset, so `"${NAME[@]}"` under `set -u` stops the
script with "NAME[@]: unbound variable". Linux has a newer bash, so nothing there shows the fault.

The check reads each bash script of the repository that sets `-u`, and scripts/lib/, whose callers set it. In these it
looks at each array that can start empty (`NAME=()` or `NAME=("$@")`), in the same file or as a global of scripts/lib/.
An expansion of such an array needs the form `${NAME[@]+"${NAME[@]}"}`, or a count of `${#NAME[@]}` that protects it:
- before it on the same line: `((${#NAME[@]} == 0)) || ...` or `((${#NAME[@]})) && ...`;
- at the start of its block: `if ((${#NAME[@]})); then` or `((${#NAME[@]} == 0)) || {`;
- above it in the same block: `((${#NAME[@]})) ||`, then `die`, `usage`, `exit`, `return`, `continue` or `NAME=(...)`.
The indentation shows where a block ends. NEVER_EMPTY names the commands whose array always has an element there,
OTHER_HOSTS the scripts that no Mac runs.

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

NEVER_EMPTY = {
    (".githooks/pre-commit", 'for package in "${packages[@]}"'): "the workspace has packages",
    (".githooks/pre-commit", """'  %s\\n' "${partial[@]}\""""): "the else of a count of 0",
    ("cookbook/close-ended-remote-sessions/close-ended-remote-sessions.sh", '"$NGTERMCTL" "${args[@]}"'):
        "each call names a command",
    ("cookbook/go-to-navigator/go-to-navigator.sh", '"$NGTERMCTL" "${args[@]}"'): "each call names a command",
    ("cookbook/go-to-navigator/go-to-navigator.sh", 'ctl "${args[@]}"'): "each call names a command",
    ("resources/agent-status/ngterm-codex-status.sh", 'codex_argv_run "${argv[@]}"'): "codex_cmd names a program",
    ("scripts/build-android.sh", 'gradle "${BUILD[@]}"'): "has_task found a task in it",
    ("scripts/build-android.sh", 'gradle "${CLEAN[@]}"'): "has_task found a task in it",
    ("scripts/build-ios.sh", 'failed+=("${LINT_ANALYZE_FAILED[@]}")'): "lint_analyze failed, and it names what failed",
    ("scripts/build-ios.sh", 'analyzer_args "${analyzed[@]}"'): "it gets the lines of a text that is not empty",
    ("scripts/build-ios.sh", '"$ANALYZE_SINCE" "${compiled[@]}"'): "the app has Swift sources",
    ("scripts/build-ios.sh", 'touch "${compiled[@]}"'): "the app has Swift sources",
    ("scripts/build-ios.sh", 'CURRENT_PROJECT_VERSION="$build" "${signing[@]}"'): "both branches set it",
    ("scripts/build-ios.sh", 'check_suppression_reasons "${sources[@]}"'): "the app has Swift sources",
    ("scripts/build-ios.sh", '--configuration .swift-format "${sources[@]}"'): "the app has Swift sources",
    ("scripts/build-ios.sh", '-create-xcframework "${xcframework_args[@]}"'): "IOS_TARGETS is a list of constants",
    ("scripts/ios-mac-run.sh", """'%q ' "${COMMAND[@]}\""""): "the parse of `run` refuses an empty one",
    ("scripts/setup-android.sh", 'for candidate in "${candidates[@]}"'): "it gets constant paths",
    ("scripts/sign-macos.sh", 'notarytool submit "$1" "${NOTARY[@]}"'): "set before notarize=true, and only then used",
    ("scripts/sign-macos.sh", 'notarytool wait "$1" "${NOTARY[@]}"'): "set before notarize=true, and only then used",
    ("scripts/sign-macos.sh", 'notarytool log "$1" "${NOTARY[@]}"'): "set before notarize=true, and only then used",
    ("scripts/sign-macos.sh", 'for name in "${submissions[@]}"'): "each architecture adds its files for the notary",
    ("scripts/test-ios-e2e.sh", 'TESTS=("${EXPANDED[@]}")'): "TESTS has a default, and each test adds an element",
    ("scripts/unit-coverage.sh", '--message-format=json "${select[@]}"'): "it is --workspace when no crate is named",
    ("scripts/unit-coverage.sh", '--no-fail-fast "${select[@]}"'): "it is --workspace when no crate is named",
}

STARTS_EMPTY = re.compile(r'(?:^|[\s;])(\w+)=\((?:"\$@")?\)')
GLOBAL_STARTS_EMPTY = re.compile(r'^(\w+)=\((?:"\$@")?\)', re.MULTILINE)
EXPANSION = re.compile(r"\$\{(\w+)\[[@*]\]\}")
GUARDED = re.compile(r'\$\{(\w+)\[([@*])\]\+"\$\{\1\[\2\]\}"\}')
SOME = r'(?:\(\(|\[ ")\$\{#(\w+)\[@\]\}(?:(?: >|" -gt) \d+)?(?:\)\)| \])'
ZERO = r"\(\(\$\{#(\w+)\[@\]\} == 0\)\)"
PROTECTS_LINE = (re.compile(rf"{SOME} && "), re.compile(rf"{ZERO} \|\| "))
PROTECTS_BLOCK = (re.compile(rf"(?:el)?if {SOME}[^|]*; then$"), re.compile(rf"{ZERO} \|\| \{{$"))
PROTECTS_REST = re.compile(rf"{SOME} \|\| (?:(?:die|usage|exit|return|continue)\b|\1=\([^)])")
NOUNSET = re.compile(r"^\s*set -\w*u", re.MULTILINE)
BASH = re.compile(r"#!.*\bbash\b|# shellcheck shell=bash")


def unprotected(text, empty):
    """(line number, line, array) of each expansion of the arrays `empty` in `text` that nothing protects."""
    found = []
    protected = {}  # array: the least indentation of the lines that its count protects
    for number, line in enumerate(text.splitlines(), 1):
        code = line.strip()
        if not code or code.startswith("#"):
            continue
        indent = len(line) - len(line.lstrip())
        reset = STARTS_EMPTY.findall(line)
        protected = {name: least for name, least in protected.items() if indent >= least and name not in reset}
        rest = GUARDED.sub("", line)
        for expansion in EXPANSION.finditer(rest):
            name = expansion[1]
            counted = any(name in count.findall(rest, 0, expansion.start()) for count in PROTECTS_LINE)
            if name in empty and name not in protected and not counted and (number, code, name) not in found:
                found.append((number, code, name))
        for count in PROTECTS_BLOCK:
            if match := count.match(code):
                protected.setdefault(match[1], indent + 1)
        if match := PROTECTS_REST.match(code):
            protected.setdefault(match[1], indent)
    return found


def findings(scripts):
    """(path, line number, line, array) of each expansion that bash 3.2 can refuse, of the {path: text} `scripts`."""
    libraries = [text for path, text in scripts.items() if path.startswith(LIBRARY)]
    shared = {name for text in libraries for name in GLOBAL_STARTS_EMPTY.findall(text)}
    return [(path, *entry) for path, text in scripts.items() if path.startswith(LIBRARY) or NOUNSET.search(text)
            for entry in unprotected(text, shared | set(STARTS_EMPTY.findall(text)))]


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
    faults = []
    used = set()
    for path, number, line, name in findings(repository_scripts()):
        exempt = {key for key in NEVER_EMPTY if key[0] == path and f"${{{name}[" in key[1] and key[1] in line}
        used |= exempt
        if not exempt:
            faults.append((path, number, name))
    for path, number, name in faults:
        print(f'{path}:{number}: bash 3.2 stops at ${{{name}[@]}} when the array is empty: '
              f'write ${{{name}[@]+"${{{name}[@]}}"}}', file=sys.stderr)
    unused = NEVER_EMPTY.keys() - used
    for path, command in sorted(unused):
        print(f"scripts/check-empty-arrays.py: NEVER_EMPTY has `{command}` of {path}, which needs no entry",
              file=sys.stderr)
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
        ("a count that only prints", 'a=()\necho "${#a[@]} of ${a[*]}"\n', ["a"]),
        ("a count with the wrong sense", 'a=()\n((${#a[@]})) || run "${a[@]}"\n', ["a"]),
        ("inside an if", 'a=()\nif ((${#a[@]})); then\n  run "${a[@]}"\nfi\n', []),
        ("inside an if of [", 'a=()\nif [ "${#a[@]}" -gt 0 ]; then\n  run "${a[@]}"\nfi\n', []),
        ("after an if", 'a=()\nif ((${#a[@]})); then\n  b=1\nfi\nrun "${a[@]}"\n', ["a"]),
        ("in the else of an if", 'a=()\nif ((${#a[@]})); then\n  b=1\nelse\n  run "${a[@]}"\nfi\n', ["a"]),
        ("inside an if of an empty array", 'a=()\nif ((${#a[@]} == 0)); then\n  run "${a[@]}"\nfi\n', ["a"]),
        ("inside an if that is also true for more", 'a=()\nif ((${#a[@]})) || b; then\n  run "${a[@]}"\nfi\n', ["a"]),
        ("inside a group", 'a=()\n((${#a[@]} == 0)) || {\n  run "${a[@]}"\n}\n', []),
        ("after a count that stops", 'a=()\n((${#a[@]})) || die "none"\nrun "${a[@]}"\n', []),
        ("after a count that fills", 'a=()\n((${#a[@]})) || a=(x)\nrun "${a[@]}"\n', []),
        ("after a count that only reports", 'a=()\n((${#a[@]})) || echo "none"\nrun "${a[@]}"\n', ["a"]),
        ("after an if below a count that stops",
         'a=()\n((${#a[@]})) || exit 0\nif ((${#a[@]})); then\n  b=1\nfi\nrun "${a[@]}"\n', []),
        ("after the function of a count",
         'a=()\nf() {\n  ((${#a[@]})) || return\n  run "${a[@]}"\n}\nrun "${a[@]}"\n', ["a"]),
        ("after a count and a new start", 'a=()\n((${#a[@]})) || exit 0\na=()\nrun "${a[@]}"\n', ["a"]),
        ("the arguments", 'a=("$@")\nrun "${a[@]}"\n', ["a"]),
        ("a count of a different array", 'a=()\nb=()\n((${#b[@]}))\nrun "${a[@]}"\n', ["a"]),
        ("a count below", 'a=()\nrun "${a[@]}"\n((${#a[@]}))\n', ["a"]),
        ("an array with elements", 'a=(x)\nrun "${a[@]}"\n', []),
        ("a comment", 'a=()\n# run "${a[@]}"\n', []),
        ("a global of a library", 'run "${shared[@]}"\n', ["shared"]),
        ("the name of a library's local", 'own=(x)\nrun "${own[@]}"\n', []),
    ]
    library = {"scripts/lib/x.sh": "# shellcheck shell=bash\nshared=()\nf() {\n  local own=()\n}\n"}
    for label, body, expected in cases:
        names = [name for _, _, _, name in findings({**library, "scripts/x.sh": strict + body})]
        assert names == expected, f"{label}: {names}, not {expected}"
    assert not findings({"scripts/x.sh": '#!/usr/bin/env bash\na=()\nrun "${a[@]}"\n'}), "a script without set -u"
    assert findings({"scripts/lib/x.sh": 'a=()\nrun "${a[@]}"\n'}) == [
        ("scripts/lib/x.sh", 2, 'run "${a[@]}"', "a")]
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
