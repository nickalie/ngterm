---
worth: yes
where: conformance/tests/ui/test_global_hotkey.py:121
added: 2026-12-17
---
# The held-chord hotkey test is not in a ratchet

`test_a_second_tap_with_the_modifiers_still_held_hides_the_quick_terminal` is the only test that runs the deferred
`SetForegroundWindow` path of `take_foreground` in `quick.rs`, and the only test that finds an injected Alt-up. Its
four sibling hotkey tests are in `conformance/rust-passing.txt` and `conformance/rust-passing-windows.txt`; this id
is in neither, so CI does not gate it.

Fix: run the id on Linux (`run-linux.sh`) and on a Windows CI runner. Add it with `check_ratchet.py --add` to each
ratchet where it passes.

Reported in the revmux review of task #52 (input e2e), rounds 2 and 3. The review fixers could not prove it: their host
has no Xvfb, and a fixer may not push a Windows CI branch.
