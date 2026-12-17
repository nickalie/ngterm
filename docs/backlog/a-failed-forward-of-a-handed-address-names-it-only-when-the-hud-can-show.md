---
worth: maybe
where: crates/ngterm-core/src/remote/link_click.rs:224
added: 2026-12-17
---
# A failed forward of a handed address names it only when the HUD can show

When the forward of an address that a program on the origin handed over (`ngtermctl browser open`) fails, the
ForwardFailed refusal panel names the address. The panel opens only when `remote_link_page_hidden` is false. When
another HUD is on the session, a cover overlay shows, or a pane in the window is zoomed, only the alert sound plays,
and the address shows on no machine.

Possible fix: let a handed refusal go around the `remote_link_page_hidden` gate (it opens only a HUD that hides
itself), or show the address in a notification.

Reported in round 4 of the review loop of task #2108 (a URL click in a remote session opens the desktop browser).
