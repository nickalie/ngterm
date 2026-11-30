---
worth: yes
where: crates/ngterm-term/tests/pwsh.rs:10
added: 2026-11-30
---
# PowerShell output in an `ngterm-term` pane stops at a full screen on macOS

Seen 2026-11-29 on the macOS CI runner (crates job of run 46321080056), in
`a_prompt_drawn_again_after_a_ctrl_c_is_a_prompt_to_jump_to`. The shell ran the typed command
`1..30 | % { "first $_" }`, and the output stopped at `first 22`, when the 24-row screen was full. No more output and no
prompt came before the 20 s deadline. The `ngterm-session` PowerShell tests passed on the same runner, and the same test
passes on Linux.

The cause is not known. It can be a defect that users see (a `pwsh` pane that stops when its output scrolls on macOS),
or a property of the test only. A possible start: .NET's Unix console asks for the cursor position (`CSI 6n`) and waits
for the answer, and the pane must answer it while the output scrolls.

Until the cause is found, the test runs on Linux only (`#![cfg(target_os = "linux")]`). Find the cause on a Mac, fix it
if it is in `ngterm-term`, and then let the test also run on macOS (for example `#![cfg(not(windows))]`). Keep Windows
out: its pseudoconsole re-renders the screen.

Before the test can pass on macOS, also change one more thing. The working directory of the test is below the long
`TMPDIR` of the macOS runner (`/private/var/folders/.../T/`), so the first prompt and its command wrap onto two rows of
the 80-column pane. The last `Prompts(-1)` check needs the full `first` command on row 0, so it cannot match. Give the
pane a short working directory, or make that check not need the full command on row 0.
