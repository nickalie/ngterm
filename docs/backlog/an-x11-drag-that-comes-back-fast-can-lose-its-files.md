---
worth: maybe
where: vendor/gpui-pre-linux/src/linux/x11/client.rs:1046
added: 2026-12-24
---
# An X11 drag that comes back fast can lose its files

GPUI does not compare the time or the window of a `SelectionNotify` with its last request for the list of a file drag.
The fault needs one drag that leaves a window and enters it again, or enters a second window, before ngterm handles the
first `XdndPosition`. GPUI then requests the list two times. A Qt source, such as Dolphin, refuses the first request,
because its time is old. GPUI takes this refusal as the answer to the second request and ignores the list that follows.
The drop inserts nothing and shows no error. It needs a slow frame or a very fast move, so it is rare.

Not reproduced: the review found it in the code.

Possible fix: keep the window and the time of the request in `Xdnd`, and ignore an answer that does not agree with
them. Change `build/patches/gpui-pre-linux/0014-x11-file-drag.patch`, whose header already says that GPUI takes only
the answer to its request.

Reported in the revmux review of task #2376 (GPUI ignores a file drop after a key press), round 4.
