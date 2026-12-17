---
worth: yes
where: conformance/tests/ui/test_global_hotkey.py:121
added: 2026-12-17
---
# The held-chord hotkey test is not in the Windows ratchet

`test_a_second_tap_with_the_modifiers_still_held_hides_the_quick_terminal` is the only test that runs the deferred
`SetForegroundWindow` path of `take_foreground` in `quick.rs`, and the only test that finds an injected Alt-up. Its
four sibling hotkey tests are in `conformance/rust-passing-windows.txt`. This id is only in
`conformance/rust-passing.txt`, so the Windows CI does not gate it.

Fix: run the id on a Windows CI runner. If it passes, add it with `check_ratchet.py --add` to the Windows ratchet.

Reported in the revmux review of task #52 (input e2e), rounds 2 and 3. Brief 2099 proved it on Linux.
