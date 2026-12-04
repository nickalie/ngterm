---
worth: yes
where: crates/ngterm-gpui/src/deck.rs:1589
added: 2026-12-04
---
# No GPUI test gives an origin overlay terminal the origin host

An overlay terminal that runs an origin job copies a paste to the origin. The deck computes this with
`origin_overlays`, from `Core::overlay_runs_on_origin`, and gives it to `overlay::terminal_spec`. The overlay tests
cover `terminal_spec` and `OriginOverlays`. The core tests cover `overlay_runs_on_origin`. But no test fails if the
deck gives `OriginOverlays::default()` to the mount. Then a file dropped or an image pasted into an origin overlay is
staged on this machine, and the program on the origin gets a path it cannot open.

Possible fix: a GPUI deck test with a presentation viewer, as the core's `commands/tests/viewer.rs` fixture has, that
opens a replica overlay from an origin frame and reads `remote_host` from the spec of its overlay terminal.

Reported in the revmux review of task #1334 (paste and drop files and images), round 2.
