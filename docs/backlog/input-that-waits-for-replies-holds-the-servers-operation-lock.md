---
worth: maybe
where: crates/ngterm-session/src/server/pane.rs:958
added: 2026-12-31
---
# Input that waits for the program to read replies holds the operation lock of the server

`Connection::operate` holds the operation lock, shared, for the full time of a message. If only unread replies keep
input out of the queue of the PTY, `Pane::write_after_replies` sleeps in that time, for at most 2 seconds. No lock of a
pane is held. An update handoff that starts then waits for the lock in `Shared::fence`. While it waits, new operations
of the other sessions can wait behind it.

The wait has a limit, and the handoff goes on after it: no input is lost and no handoff fails because of it. The input
and the unread replies must together be larger than 1 MiB, so this is rare. This is from the code, and no test shows it.

A correction must sleep outside the operation lock and take the lock again for each try. It must then look at the
generation again, because a handoff can start in the meantime. The input is lost in that case, so decide first if a
handoff must wait for it.
