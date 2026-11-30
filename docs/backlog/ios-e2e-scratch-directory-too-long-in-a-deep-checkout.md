---
worth: yes
where: scripts/test-ios-e2e.sh:111
added: 2026-11-29
---
# The iOS e2e script makes its scratch directory in a target dir that can be too long

`scripts/test-ios-e2e.sh` makes the scratch directory in cargo's target dir unless MOBILE_E2E_WORK_ROOT is set. In a
deep checkout, such as a `.teamlead/worktrees/<name>` worktree, the private control socket under it is longer than 103
bytes, and the script stops after the build with "the control socket path is too long" (line 207).

`scripts/test-mobile-e2e.sh` and `scripts/test-android-e2e.sh` had the same fault. They now get their root from
`e2e_work_root` in `scripts/lib/native.sh`: the target dir, then $TMPDIR, then /tmp, by the byte length of their
longest socket path, and an override that is too long is refused before the build. Use that helper in the iOS script
with its own socket tail, and prove it with a run on the simulator in a deep worktree.
