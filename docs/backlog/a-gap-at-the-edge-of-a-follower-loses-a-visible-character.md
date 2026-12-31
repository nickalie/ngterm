---
worth: maybe
where: crates/ngterm-session/src/server/snapshot.rs:408
added: 2026-12-31
---
# A gap at the edge of a client of another grid can lose a character of the visible rows

The formatter steps over the blank cells of a row (CUF). If the text before such a gap ends in the last column of the
client, the step ends the wrap that is due, and the next character goes over the last one. In the history, each gap
starts with a space for such a client (`spaced` in `server/snapshot/history.rs`). The visible rows (item 5 of the module
docs) do not have that space.

It occurs for a client that follows with fewer columns than the session, and for the app at the grid of the session if
an emoji is wider there with grapheme clusters. It was so before the history got its wraps back (task 2599).

It stays because the next output or resize of the program usually draws these rows again, and a screen of another grid
does not look like the session's in any case. `spaced` cannot go over all of item 5: its bytes also hold the modes, the
tab stops and the cursor, and a client of the session's grid must get the same cells.
