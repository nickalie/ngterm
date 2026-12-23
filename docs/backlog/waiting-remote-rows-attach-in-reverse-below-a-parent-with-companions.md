---
worth: maybe
where: crates/ngterm-core/src/model/saved_remote_rows.rs:136
added: 2026-12-23
---
# Waiting remote rows attach in reverse below a parent with companions

An older build saved attached rows without `row`. Such rows wait until their machine answers. Two of them that follow
the same local row A can attach in reverse order when A has a companion C by then: a new companion, or one that Open
Recent put back.

`saved_remote_row_index` looks for a row with a later `order` from the slot after A. It stops at C, because C is a
local row. `add_session` then moves each row past the group of A. The first row gives [A, C, R1], and the second one
gives [A, C, R2, R1]. The next snapshot saves this order. No row is lost, and C stays below A.

This is from the code. No test shows it yet. Rows that the current build saves go back at the restore and do not wait.

Fix: start the search at `group_end` of the anchor. Add a test with a companion below the anchor and two waiting rows.

Reported in the revmux review of task #2146, round 1.
