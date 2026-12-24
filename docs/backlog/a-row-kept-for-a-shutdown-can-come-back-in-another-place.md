---
worth: yes
where: crates/ngterm-core/src/model/shutdown_rows.rs
added: 2026-12-24
---
# A row kept for a shutdown can come back in another place

The programs, pins and conversations of a kept row are correct, but its place in the lists can be wrong:

- `row_before` counts the attached rows and the page rows above the row, and the snapshot does not have the attached
  ones. Thus the row can come back too far down.
- The row leaves `flagged_order` and `session_recency` when it closes, and only the workspace gets it back.
- `forget_recent_of_kept_rows` removes the Open Recent entry also when the workspace of the row is gone. If the last
  window closes before the quit, the entry stays beside the row.

Fix: count only the rows that `is_persistable` accepts, record the place in the two lists, and remove the Open Recent
entry where the row goes back into the snapshot.

Reported in the revmux review of task #2341, round 1. It was outside the limit of that review.
