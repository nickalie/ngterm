"""Remove the corrections of task 2891, one or all."""
import pathlib
import sys

CHANGES = {
    "msys": ("crates/ngterm-session/src/process_table/mod.rs", "program.has_msys_foreground && ", ""),
    "rewrap": ("resources/shell-integration/pwsh/ngterm.ps1", "        & $state.Rewrap\n", ""),
    "plain": ("crates/ngterm-term/src/launch.rs", "        self.integrate_powershell(launch, &mut command, &mut vars);\n", "        if false { self.integrate_powershell(launch, &mut command, &mut vars); }\n"),
}
for name in CHANGES if sys.argv[1] == "all" else [sys.argv[1]]:
    path, old, new = CHANGES[name]
    file = pathlib.Path(path)
    text = file.read_bytes().decode().replace("\r\n", "\n")
    assert text.count(old) == 1, (name, text.count(old))
    file.write_bytes(text.replace(old, new).encode())
