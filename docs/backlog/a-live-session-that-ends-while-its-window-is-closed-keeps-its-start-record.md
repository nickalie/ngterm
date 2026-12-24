---
worth: no
where: crates/ngterm-core/src/commands/live/launch.rs
added: 2026-12-24
---
# A live session that ends while its window is closed keeps its start record

`PaneStarts` records if a pane runs its creation command or a login shell. The end of the program removes the record.
If the window is closed at that time, the core does not see the end. When the window opens again, a new live session
starts under the old record. If the two sessions started in different ways, the exit code 129, 137 or 143 is read
wrongly: a shutdown can lose the row, or a closed row can come back.

This is not a real risk now. It must have a window that closes and opens in one run, a program that ends between, and
an end with one of these codes in the 5 seconds before the quit.

Fix: let the session server tell at each attach if it made the session. A list of the live sessions at each attach can
block the main loop.

Found in the review loop of task #2341, round 2. No run showed it.
