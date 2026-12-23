---
worth: maybe
where: crates/ngterm-ctl/src/agent/rerun.rs:110
added: 2026-12-23
---
# A Claude background job on Windows always pins the PowerShell form

For a background job of the Claude Code daemon, `ngtermctl agent rerun` runs the restore hook again for the pane of
the conversation. It does not know the shell of that pane, thus it removes `NGTERM_SHELL`, and the hook writes the
PowerShell form. A Git Bash or Command Prompt pane cannot run that line after a reboot. PowerShell panes are correct,
and POSIX is not affected. It was so before the pin came to Live mode.

Fix: let `agent.locate` return the shell of the pane, and set `NGTERM_SHELL` from it.

Reported in the revmux review of task #2332, round 2.
