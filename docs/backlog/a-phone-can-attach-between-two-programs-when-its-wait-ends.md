---
worth: no
where: crates/ngterm-mobile/src/pane.rs:851
added: 2026-12-22
---
# A phone can attach between two programs when its wait ends

After quick restarts, a phone waits before it attaches again (`Panes::follow` in ngterm-mobile). `live list` showed
that the pane runs before the wait, and the phone does not read it again after the wait. If the origin restarts the
pane again at the moment when the wait ends, the attach can come before the new program. It then makes a session of the
gone guard, which the attach of the origin joins and ends with. An attach after a lost link has the same gap.

Not fixed: it needs one more restart in less than a minute, with its gap between two programs (about 0.1 s) at the
moment when the wait ends. One more read makes the gap smaller but does not close it. To close it, the session server
must not let an attach of the origin join a session of the gone guard. That change is outside task #2093.

Found in the redesign of the review fixes of task #2093.
