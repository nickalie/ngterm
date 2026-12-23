---
worth: maybe
where: resources/agent-status/ngterm-codex-status.sh:363
added: 2026-12-23
---
# A Codex on Windows that could not resume its conversation keeps the old pin

If the conversation of a pin is gone, the pin starts a new Codex. That Codex pins its own conversation at the first
prompt. If the user ends it before a prompt, the end must clear the pin of the old conversation. On Linux and macOS the
hook sees that the Codex process ended, and clears it. On Windows the hook runs under Git Bash and sees no Codex
process, thus the old pin stays, and each reboot starts a new, empty Codex there until the next prompt.

Fix: find the Codex process of the pane on Windows, for example in `ngtermctl`, and give it to the hook.

Reported in the revmux review of task #2332, round 2.
