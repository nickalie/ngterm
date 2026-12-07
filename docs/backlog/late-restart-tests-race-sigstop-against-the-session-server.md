---
worth: yes
where: conformance/tests/protocol/test_remote_restart_late.py:50
added: 2026-12-07
---
# The late-restart tests race SIGSTOP against the session server

`test_remote_restart_late.py` (`Stall`) and the mobile e2e step `steps::restart_late` (`stall_on_new_child`) make a
late shell: they stop the origin's live session server with SIGSTOP when it forks the replacement shell. The time of
the stop is not deterministic, and two races follow from it:

- A stop that comes late: the server lists the new pane as soon as it inserts it, and the origin's restart lists
  every 100 ms. A listing that the server answers before the stop verifies the restart, and the test fails.
- A stop that comes early: the server has not yet sent the first answer of the replacement attach. The origin's
  attach then gives up after `ATTACH_TIMEOUT` (15 s), the pane is lost and the session ends. The late-shell cases
  release the server at the reply (about 13 s), so they pass in time. But
  `test_a_shell_that_starts_past_the_follow_is_not_published` stops the server for more than 60 s: in this race the
  follow ends because the pane is lost, not because of its 60 s deadline. The test passes, but it does not test the
  deadline. A walk in QA 1696 on a headless origin took this path.

A faster or a slower stop moves the risk from one race to the other. Only a seam removes both. For example, the
session server can hide the leader of a pane that it spawned while a test-only hold (an environment variable that
names a file) exists, and keep its attach answers. Then the origin's listings answer in time, the attach completes,
and the follow ends on its deadline. With that seam, test 2 also asserts that the origin's session is still live
before the release.
