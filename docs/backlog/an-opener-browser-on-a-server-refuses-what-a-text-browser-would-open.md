---
worth: maybe
where: crates/ngterm-term/src/opener.rs:1
added: 2026-12-17
---
# An opener BROWSER on a server refuses what a text browser would open

On a Linux machine with no display, a pane that inherits no `BROWSER` gets ngterm's opener as `BROWSER`. The opener
hands an http or https address of a session pane to ngterm and fails on all other input. It runs no other opener, so
two ngterm openers can never call each other. Thus a program that reads `BROWSER` (`cargo doc --open`, `man -H`,
`xdg-open` with no desktop) and gives it a file now gets an error. Before, such a program could find a text browser
(`www-browser`, `w3m`, `lynx`) on that machine.

The risk is small: the machine has no display, so only a text browser can open the file, and a user who wants one can
set `BROWSER` to it, which ngterm keeps.

Possible fix: for a file, or an address that ngterm refuses, run `www-browser` when it exists. Do not run an
`xdg-open`, as that can be another ngterm opener.

Reported in the redesign of the review loop of task #2108 (a URL click in a remote session opens the desktop browser).
