---
worth: maybe
where: crates/ngterm-core/src/commands/typing.rs:213
added: 2026-12-30
---
# Two early texts for one pane can arrive in the wrong order

A `session.type` into a pane with no terminal and no live session tries again each 30 ms, 12 times at most. In that
pause it has no entry in the queue of `Listings` (`crates/ngterm-core/src/commands/live/listing.rs`). A second
`session.type` for the same pane can then go first:

- It comes in the pause, and the pane has its terminal now. It types at once.
- It waits for listing 2 when listing 1 of the older command shows no live session. Listing 2 shows one, and the older
  command waits for listing 3.

Both commands answer `ok`, but the pane gets "ba". The two commands come from different connections, because one
connection sends its next request after the answer. The pause is older than the queue, and the race is too.

Possible fix: keep the place of a `session.type` in the queue from its request to its answer, and let `turn` and
`holds` keep a younger command for the same pane behind it. Commands for other panes must stay free. The younger command
then waits past the end of its own time, by the tries that the older one still has, so this needs a limit.

Reported in the revmux review of task #2232 (the listing of the live sessions off the main loop), round 1.
