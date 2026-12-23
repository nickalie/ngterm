---
worth: yes
where: crates/ngterm-ctl/src/agent/options.rs
added: 2026-12-24
---
# An agent typed in capitals on Windows has a pin without options

`arguments_of` compares program names with case and removes only a lowercase `.exe`. On Windows, `Claude`, `claude.EXE`
or `node.EXE` is thus not found, and the restore pin has no options.

Fix: compare with `ngterm_core::command_restore::same_program`, which has the Windows rule for names.

Reported in the revmux review of task #2340, round 1.
