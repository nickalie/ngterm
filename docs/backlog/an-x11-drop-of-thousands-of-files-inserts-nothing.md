---
worth: maybe
where: vendor/gpui-pre-linux/src/linux/x11/client.rs:1022
added: 2026-12-24
---
# An X11 drop of thousands of files inserts nothing

An X11 source sends a list that is too large for one property in parts (`INCR`). The drop code of GPUI reads only one
property, so it gets no path. GTK 3 does this above 262144 bytes or less, which is about 2,600 files with URIs of 100
bytes. Such a drop is rare, and the fault is older than task #2376.

Not reproduced: the review found it in the code.

Possible fix: read the parts as `x11/clipboard.rs` in the same crate does.

Reported in the revmux review of task #2376 (GPUI ignores a file drop after a key press), round 2.
