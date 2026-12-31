---
worth: maybe
where: crates/ngterm-session/src/server/snapshot/history.rs:180
added: 2026-12-31
---
# An emoji line of the history that was printed with mode 2027 keeps its old breaks

A snapshot joins the soft wraps of a line only if the joined text comes back as the rows of the session. `last_row`
examines this on a terminal without grapheme clusters, the default of the server. If a program turns mode 2027 on
(`CSI ?2027h`), the terminal of the session has clusters on too. An emoji can then have another width than in the
examination. The rows do not come back, and the line is written as laid out, with a break after each row.

The line then keeps the breaks of the old width on each client. No character is lost, no row is lost or doubled, and the
other lines still wrap again.

The mode at the time of the snapshot does not tell how a line was printed, so it cannot select the examination. A
correction must examine a text that is not ASCII a second time, with clusters, when the first examination fails. That
adds to the time that the pane holds its lock in the worst case (about 0.6 s now), so measure it. The module docs of
`history.rs` and `docs/development.md` say that the server has the mode off. Add there that a program can turn it on.
