---
worth: maybe
where: crates/ngterm-gpui/src/terminal/mouse.rs
added: 2026-12-29
---
# A click that gives a terminal the keyboard still selects and is reported

Ghostty's GTK and macOS apps drop the whole left click that only moves the keyboard to a split (`surface.zig`,
`suppress_left_mouse_release`; `SurfaceView_AppKit.swift`, `suppressLeftMouseUntilRelease`). In ngterm this click leaves
the shell's cursor, but it still selects, opens a link and goes to a program that tracks the mouse, as in upstream.

It is also the first click of a double-click. A second click on the same cell within `click-repeat-interval` thus
selects the word, where Ghostty moves the shell's cursor. No wrong key goes to the shell.

Fix: decide first if ngterm follows Ghostty or upstream here. For Ghostty, `TerminalView::mouse_down` returns after it
takes the focus when `had_focus` is false.

Reported in the revmux review of task #2515, round 2.
