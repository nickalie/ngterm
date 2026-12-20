# agent_screens

Raw PTY bytes of Claude Code 2.1.317 and Codex 0.166.0 at a phone (44x36), tablet (100x40) and desktop (160x48)
grid, with the byte offsets (`*.marks.json`) at which the idle prompt, a working turn, a permission dialog and
Claude's `AskUserQuestion` picker were on screen. How they were recorded and what each state shows:
`crates/ngterm-core/tests/fixtures/agent_chat/README.md`.

`pi-*` is Pi 1.10.0 at the same grids. Its marks: `idle`, `draft` (three rows, the middle one blank), `long_paste` (its stand-in), `working`,
`working_draft` (typed during the turn), `aborted` (idle after Esc), `select` and `confirm` (dialogs of an extension),
`idle_after`, `slash_menu` and `working_menu` (the suggestions for a typed `/`, idle and in a turn), `idle_cleared`
and `idle_cleared_2` (idle once a draft was cleared), `scrolled` (a draft of eight lines, taller than the box at 44x36
and 100x40), and `overlay` and `working_overlay` (an extension's overlay with the focus over the top right corner,
idle and in a turn, the box in view under it).

`claude-named-44x36` is Claude Code 2.1.325 at the phone's grid in a session with a name (`-n team-lead`), which it
draws into the rule over its prompt and, while a dialog is up, as one more row under the dialog. Its marks: `idle`,
`working`, `permission` (a `Bash` dialog), `question` (the picker), `idle_suggestion` and `idle_hr` (idle again, after
the picker and after a reply that drew a rule and a table), `idle_long_name` (renamed to a name too long for the row,
which loses the rule's left part and ends with `…`) and `idle_short_name` (a two-letter name).
