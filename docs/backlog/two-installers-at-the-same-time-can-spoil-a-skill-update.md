---
worth: later
where: crates/ngterm-app/src/integrations/files.rs (replace_tree)
added: 2026-12-16
---
# Two installers at the same time can spoil a skill update

`replace_tree` makes a skill update in one folder, `skills/.ngterm-update`, without a lock. If a second installer
starts on the same home while the first one copies, it removes the copy of the first. One update can then fail, and in
a short window the installed `ngterm` skill can stay absent or incomplete. A skill without `SKILL.md` then counts as a
skill of the user, and later installs leave it alone.

This is not a usual case. A server install runs its two installers one after the other, and one state directory has one
instance. Two starts with different state directories, or the desktop and a headless start, must meet in the same
moment. Only ngterm's own copy of the skill is at risk, not a text of the user. To repair it, remove the folder and
install again. The config merges of the same installers also have no lock.

Option: one lock for a full run of the installers, not for the skill alone. The review of team task #48 (round 1) had a
lock for each work folder, and the redesign removed it because of its size.
