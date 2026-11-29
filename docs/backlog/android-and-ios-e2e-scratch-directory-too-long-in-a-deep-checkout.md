---
worth: yes
where: scripts/test-android-e2e.sh:172
added: 2026-11-29
---
# The Android and iOS e2e scripts make their scratch directory in a target dir that can be too long

`scripts/test-android-e2e.sh` and `scripts/test-ios-e2e.sh` make the scratch directory in cargo's target dir unless
MOBILE_E2E_WORK_ROOT is set. In a deep checkout, such as a `.teamlead/worktrees/<name>` worktree, the private control
socket under it is longer than 103 bytes, and the script stops with "the control socket path is too long".

`scripts/test-mobile-e2e.sh` had the same fault. It now selects the target dir, then $TMPDIR, then /tmp, by the byte
length of its longest socket path, and refuses an override that is too long before the build. Move that selection
into `scripts/lib` with the socket tail as an argument, and use it in the three scripts. Prove each mobile script with
a run on its device in a deep worktree.
