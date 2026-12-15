---
worth: yes
where: crates/ngterm-core/src/remote/relaunch.rs
added: 2026-12-15
---
# Attached rows come back after a relaunch with less than upstream's

Upstream also restores the rows attached from another machine (#999, v0.43.0: `ControlServer+AttachedRestore.swift`,
`AppStore+AttachedRestore.swift`). At v0.45.0 it does more than this build:

- It shows the rows at once. This build keeps them out of the tree until their machine answers.
- It tries the machine again without a limit. This build drops the rows after a week.
- It closes a terminal row only when the complete `zmx list` of the machine has no claim for the session. This build
  drops a row when `live tree` does not list the session. Thus, if the window of a session is closed on the origin
  during the relaunch, the row is lost, although the session continues. Fix this part first: read `live list` before
  the drop.
- It keeps a row that cannot attach. This build drops it and names it in a banner.
- It restores page rows. This build does not save them. A page companion does not come back through its parent, because
  the parent saved it as handled.
- It restores the id, flag, tint, context, font size, split ratio, backgrounds and collapsed state of a row. This build
  gives the row a new id and restores only its local name, place, handled companions and leads.

Not fixed in task #42: that task only adds tests. `test_remote_presentation.py` asserts the part that the two apps
share. Reported by the revmux review of task #42, rounds 1 and 2.
