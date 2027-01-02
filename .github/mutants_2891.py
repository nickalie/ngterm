"""Remove the corrections of task 2891, one or all."""
import pathlib
import sys

RULE = "crates/ngterm-session/src/process_table/mod.rs"
CHANGES = {
    "foreground": (RULE, "program.has_msys_foreground() && ", ""),
    "waits": (RULE, "\n        .filter(|_| msys_shells_wait_for_a_job(root, members));", ";"),
    "group": (RULE, " || program.is_in_the_group_of_its_shell(members);", ";"),
    "rewrap": ("resources/shell-integration/pwsh/ngterm.ps1", "        & $state.Rewrap\n", ""),
}
for name in CHANGES if sys.argv[1] == "all" else [sys.argv[1]]:
    path, old, new = CHANGES[name]
    file = pathlib.Path(path)
    text = file.read_bytes().decode().replace("\r\n", "\n")
    assert text.count(old) == 1, (name, text.count(old))
    file.write_bytes(text.replace(old, new).encode())
