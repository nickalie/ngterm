---
worth: yes
where: crates/ngterm-gpui/src/hud.rs:211
added: 2026-12-11
---
# A HUD panel's link hover does not follow new output under a still pointer

A HUD panel's terminal view is passive: it never sets `pointer.over`, so `TerminalView::link_follows_output` does not
run for it. The panel's underline, pointing hand and label come only from `PanelHover::refresh`, on a move, a modifier
change or an exit. A Ctrl-click in the panel finds the link in the terminal as it is now (`link_under`), so a URL that
the painter prints under a still pointer opens, but it shows no underline, hand or label. A link that new text
overwrites keeps its old underline until the pointer moves.

Possible fix: when the panel's terminal changes, the HUD layer calls `PanelHover::refresh` again with the window's
pointer position and modifiers. This needs a window-scoped observer of the panel's terminal, which `hud::spawn` does
not have now.

Reported in the revmux review of task #1500 (Ctrl-click opens a link printed under a still pointer), round 2.
