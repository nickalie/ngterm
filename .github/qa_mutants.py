"""QA probe only: removes one fact of the foreground rule from the code. `qa_mutants.py list`, or a name to apply."""
import sys

RULE = "crates/ngterm-session/src/process_table/mod.rs"
TABLE = "crates/ngterm-session/src/process_table/windows.rs"
MARKS = "crates/ngterm-term/src/effects.rs"
PWSH = "resources/shell-integration/pwsh/ngterm.ps1"
ALL_OF_THE_TREE = (
    TABLE,
    "facts(record.pid).is_some_and(|program| own.as_ref().is_none_or(|own| !program.is_apart_from(own)))",
    "own.is_none() || facts(record.pid).is_some()",
)
OLD = """let _ = line;
    if root.argv.as_deref().is_some_and(is_command_wrapper) {
        return Some(shell);
    }
    let oldest = members
        .iter()
        .filter(|member| member.pid != shell && member.started >= root.started)
        .filter(|member| {
            member
                .argv
                .as_deref()
                .is_some_and(|argv| !argv.is_empty() && !is_idle_shell(argv, None))
        })
        .min_by_key(|member| (member.started, member.pid));
    Some(oldest.map_or(shell, |member| member.pid))"""
MUTANTS = {
    "old-rule": [
        (RULE, "Some(foreground_program(root, members, line).map_or(shell, |program| program.pid))", OLD),
        ALL_OF_THE_TREE,
    ],
    "unsigned-marks": [
        (
            MARKS,
            "let own = own_report(&text);",
            "let own = own_report(&text).or(Some(OwnReport::Line { since: std::time::SystemTime::now() }));",
        )
    ],
    "children-count": [(RULE, "if !process.is_idle_shell() {", "if program.is_none() && !process.is_idle_shell() {")],
    "orphans-never": [(RULE, "if !forks || programs.iter()", "if true || !forks || programs.iter()")],
    "no-console": [(RULE, "console.is_some_and(|(its, shells)| its != shells) || ", "")],
    "no-process-group": [(RULE, " || group.is_some_and(|(its, shells)| its != shells)", "")],
    "no-report": [(RULE, " && line.can_hold_foreground(program.started)", "")],
    "orphans-count": [(RULE, "if !forks || programs.iter()", "if programs.iter()")],
    "group-of-all": [ALL_OF_THE_TREE],
    "prompt-always-signed": [
        (PWSH, "if ($reader -and [object]::ReferenceEquals($reader.ScriptBlock, $state.Reader)) {", "if ($true) {")
    ],
    "no-wait": [(PWSH, "if ($now - $state.Ended -lt 160000) {", "if ($false) {")],
    "late-time": [(PWSH, "$since = [System.Math]::Max($state.Ended, $now - 160000)", "$since = $now")],
}
if sys.argv[1] == "list":
    print("\n".join(MUTANTS))
    raise SystemExit
for path, old, new in MUTANTS[sys.argv[1]]:
    with open(path, encoding="utf-8", newline="") as file:
        text = file.read()
    if "\r\n" in text:
        old, new = old.replace("\n", "\r\n"), new.replace("\n", "\r\n")
    assert text.count(old) == 1, (path, old, text.count(old))
    with open(path, "w", encoding="utf-8", newline="") as file:
        file.write(text.replace(old, new))
