---
worth: yes
where: crates/ngterm-mobile/src/sessions.rs:555
added: 2026-12-02
---
# The phone's End Session only detaches a session that its origin attached from a third machine

The desktop's End Session sends `session close --terminate` to an origin whose hello lists `restart.respawn` (0.43 or
later), so a session that the origin attached from a third machine ends there too. ngterm-mobile's `sessions::end`
and the catalog `EndSession` operation still send the plain `session close` (`end_session_arguments`). On the phone,
End Session on such a session closes only the origin's attach, and the session continues to run on the third machine.
The two frontends do different things for the same menu item.

Not fixed in task #1403: that task kept mobile product code out of its scope. The phone's End Session runs over ssh
alone and does not know the origin's presentation kinds at that time, so the fix must find the origin's version first
(for example, from the listing or from the last hello of the session's stream) and then select the terminate form.
Script the `--terminate` request in `actor/tests.rs` when the fix lands.

Reported by the revmux review of task #1403, round 1.
