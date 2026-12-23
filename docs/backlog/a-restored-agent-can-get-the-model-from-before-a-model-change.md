---
worth: yes
where: crates/ngterm-ctl/src/agent/options.rs
added: 2026-12-24
---
# A restored agent can get the model from before a /model change

`set_model` compares the model of the hook payload with the one of the command line by substring. A new name that
contains the old one (`gpt-5.1` to `gpt-5.1-codex-mini`, `claude-opus-5` to `claude-opus-5-6`) thus counts as no change.
A Codex model with no `-`, `.` or `/` (`o3`) counts as an alias and is never replaced. After a reboot the agent has the
older model. Its access does not change.

Fix: use the substring only for the family aliases of Claude Code (`opus`, `sonnet`, `haiku`, `fable`), compare other
names for equality without the `[...]` suffix, and let only Claude Code have unknown aliases.

Reported in the revmux review of task #2340, rounds 1 and 2.
