---
worth: no
where: crates/ngterm-core/src/restore/capture.rs
added: 2026-12-25
---
# A command that only `restore.capture` saved is lost at a shutdown

If a shutdown ends a typed program before the quit capture, the capture keeps only a command that an autosave pass
saved. A command that only `ngtermctl restore capture` saved is cleared, as upstream does.

This is not a real risk. The program must start and be captured on demand, and the shutdown must come, all between two
passes (5 minutes). The next pass saves the same command as its own.

Fix: let `PaneRestore::set_foreground` record the command line of the pane too, and ask for a saved command and not for
a sample in `Session::sample_was_stopped`.

Found in the redesign of the review loop of task #2397. No run showed it.
