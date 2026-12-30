---
worth: yes
where: conformance/tests/protocol/test_remote_split_live_pane.py:65
added: 2026-12-30
---
# The split live pane test reads a stale lead on the viewer

`test_a_split_made_on_the_viewer_is_one_live_pane_on_both_machines[headless]` fails at times under load with `pane is in
use on the Mac it runs on; take the lead to drive it from here`. In 9 runs it failed 3 times, on builds with and without
the last change of task 2232.

The origin takes the lead of the right pane, and then `_lead_here` reads the lead on the viewer. The likely cause: the
report of the new leader did not come to the viewer yet, so its tree still says `leader`. `_lead_here` then does not take
the lead, the report comes, and `session.text` is refused. The helper must first wait until the viewer reports `follower`
when the other machine took the lead.
