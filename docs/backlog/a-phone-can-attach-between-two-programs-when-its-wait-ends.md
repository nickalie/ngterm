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

An attach with no wait has the gap too, between the read and the moment when the attach arrives at the session server.
On a slow host, the e2e test `a_phone_shows_the_second_of_two_restarts_at_once` of ngterm-mobile
(`restarts::a_pane_follows_two_restarts_at_once`) can reach it: the phone reads the first program, and the second
restart stops that program before the attach arrives. The test then fails on the reply of the second restart, or
because the second program does not show.

Not fixed: it needs one more restart after the read, with its gap between two programs (about 0.1 s) at the moment
when the attach arrives. One more read makes the gap smaller but does not close it. To close it, the session server
must not let an attach of the origin join a session of the gone guard. That change is outside task #2093.

Found in the redesign of the review fixes of task #2093.
