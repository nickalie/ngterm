---
worth: later
where: crates/ngterm-session/src/server/snapshot.rs:144
added: 2026-12-30
---
# A blink that a program turned off alone is lost at an attach

A program can stop the blink with `CSI ?12l` and no DECSCUSR (the `cnorm` of xterm-256color does this). The snapshot
does not carry it, because the terminal of the session is steady by default. A viewer whose own cursor blinks thus
starts to blink again after an attach. The two mobile DESIGN.md files say so.

Not known: if users see this as a fault. The correction must record in the server that a program wrote mode 12.
