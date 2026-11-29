---
worth: yes
where: conformance/tests/protocol/test_remote_window_refusal.py:44
added: 2026-11-29
---
# Remote window tests wait less for `window.remote.open` than the open can take

`window.remote.open` answers once the window settles, or after its own wait of 20 s (`OPEN_POLLS` in
`ngterm-core`'s `remote/catalog/run.rs`). Most conformance tests send it with `Ctl.request`, which waits the
client's default of 10 s. On a loaded host the window can take more than 10 s to settle, and the test fails with
`ClientTimeout` before the open answers.

Seen 2026-11-29: `test_remote_window_refusal.py::test_a_host_without_a_catalog_is_refused_for_good[instance]` (a
ratchet id) failed so at load average 43–50, and passed alone at the same load a minute later.

`conformance/tests/ui/test_remote_window_ui.py` already opens through a helper that waits longer (`_open`). Do the
same for the other calls (`grep -rn 'request("window.remote.open"' conformance/tests`): give the harness one
helper, for example on `remote_origin`, whose wait is longer than the open's own wait, and use it everywhere.
