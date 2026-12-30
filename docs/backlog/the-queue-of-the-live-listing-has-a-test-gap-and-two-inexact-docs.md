---
worth: yes
where: crates/ngterm-core/src/commands/live/listing.rs:12
added: 2026-12-30
---
# The queue of the live listing has a test gap and two inexact docs

The code is correct in all three points.

- **Test.** No test fails if `Named::mailboxes` (`crates/ngterm-core/src/commands/messages.rs`) does not return
  `Panes::All` for `msg.send --all`. A later send could then arrive before a broadcast that waits. Add a case with
  `all = true` to `a_send_that_needs_no_listing_stays_behind_an_older_one_for_its_mailbox`.
- **Module doc of `listing.rs`.** It says that each command that needs no listing waits for an older one that changes the
  same pane. Only `msg.send`, `session.type` and `session.progress` do, and only behind a command of their group. That
  older command can also be one that only reads the pane.
- **Doc of `typing::begin`.** It does not name this wait. The wait is for the left and the right pane, not for the
  scratch.

Reported in the revmux review of task #2232 (the listing of the live sessions off the main loop), round 1.
