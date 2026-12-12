---
worth: yes
where: crates/ngterm-gpui/src/sidebar/drag.rs:419
added: 2026-12-12
---
# A companion drop below a parent's last companion ignores the pointer's indent

When the user drags a companion into the gap under a parent's last companion, upstream's `NSOutlineView` reads the
pointer's indent (x). A pointer at the companion indent keeps the session a companion of that parent. A pointer at the
top-level indent makes it a top-level session in that gap. `propose_promotion` reads only the height (y) of the
pointer, so ngterm always gives the top-level result there.

The ui test `test_a_companion_dragged_into_the_gap_before_a_top_level_row_becomes_top_level_before_it`
(`conformance/tests/ui/test_companion_move_ui.py`) puts a plain top-level row above its gap, so that both builds agree.
Upstream's own test (`testACompanionDroppedInATopLevelGapOrOnAWorkspaceRowBecomesTopLevelThere`) drops in the gap
under the parent's last companion.

Possible fix: port the indent rule into `propose_promotion` and the companion drop proposal, then add a ui case that
drops in the gap under a parent's last companion at each indent, green on the reference first.

Reported in the revmux review of task #1934 (ui layer failures on the full reference run), round 1.
