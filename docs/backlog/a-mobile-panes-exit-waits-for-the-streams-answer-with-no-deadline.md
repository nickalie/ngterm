---
worth: no
where: crates/ngterm-mobile/src/actor/ends.rs:30
added: 2026-12-18
---
# A mobile pane's exit waits for the stream's answer with no deadline

When the attach of a pane exits, `ends::check` (ngterm-mobile) first pings the origin on the session's stream, and
reads `live list` only after the answer. The ping has no deadline of its own. If the origin's app hangs at that
moment while the link stays open, the pane shows its last screen with no panel until the stream is stale
(`STALE_AFTER`, 30 s), and a retry does nothing.

Not fixed: the origin's app must hang just as an attach ends, and `live list` gets no answer then either. The stale
stream releases the question, with the same result. A deadline needs a timer and a retry path across
`presentation.rs` and `pane/ends.rs`, for a panel that shows some seconds earlier.

Reported by the revmux review of task #2093, round 1 (adversarial-3).
