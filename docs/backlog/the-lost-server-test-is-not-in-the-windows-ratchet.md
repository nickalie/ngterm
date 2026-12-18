---
worth: yes
where: conformance/tests/protocol/test_remote_lost_server.py:79
added: 2026-12-18
---
# The lost-server test is not in the Windows ratchet

Task #2201 fixed a Windows flake: a remote row closed when the session server died, and did not read ended. Its
conformance test `test_a_dead_session_server_ends_every_row_in_two_windows_also_after_a_guard_attach[headless]` is
only in `conformance/rust-passing.txt`, so the Windows CI does not gate it. The test can run on Windows: its guard
attach goes through `live_client.leading_client`, which uses the Windows guard there, and its kill uses
TerminateProcess there. Nobody ran it on a Windows runner yet. The same gap is older for
`test_remote_window_panes.py`.

Fix: run `test_remote_lost_server.py` on a Windows CI runner. Add the ids that pass with `check_ratchet.py --add` to
`conformance/rust-passing-windows.txt`.

Reported in the revmux review of task #2201, round 3 (run `03-conformance-test`).
