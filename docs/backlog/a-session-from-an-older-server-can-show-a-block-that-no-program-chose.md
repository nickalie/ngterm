---
worth: no
where: crates/ngterm-session/src/server/pane.rs:1682
added: 2026-12-30
---
# A session from an older server can show a steady block that no program chose

A terminal of the session server has a hollow block where no program chose a cursor. A server from before this mark used
a block, which a program can also choose. The update sets the mark on the screen that follows its default. It cannot
reach a primary screen under a full-screen program, or a screen where a program left its cursor. If the shell there
never sends DECSCUSR, a viewer that attaches later shows a steady block in place of its own cursor.

Rejected: only a session that crosses from an older server has this, and the next DECSCUSR or reset ends it. The shell
integration sends one at each prompt. A flag in the handoff was tried in task 2684. It lost each block that a program
chose, and it was wrong after a downgrade.
