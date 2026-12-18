---
worth: maybe
where: crates/ngterm-session/src/client/creating.rs
added: 2026-12-18
---
# A live session that its server creates after the second kill runs with no pane

When a pane closes during its first attach, the attach ends the session after its last try (`Creating::finish`). Two
rare sequences can still leave the session with no pane:

- The last try times out or loses its connection, but the slow server read the request. It creates the session after
  the kill of `finish`. The client cannot see this.
- `session.restart` kills on a thread of its own. The pane closes during that kill, and the kill then fails.
  `withdraw` also takes back the mark of the close. This has an effect only if a first attach is open at that time.

Not reproduced: both come from the code. The first one must have a server that stalls for longer than the attach
timeout.

Possible fix: let the server refuse to create a session for an attach whose client is gone. For the second sequence,
count the marks of a session instead of one flag.

Reported in the review loop of task #2186 (an update keeps the local sessions), before round 3.
