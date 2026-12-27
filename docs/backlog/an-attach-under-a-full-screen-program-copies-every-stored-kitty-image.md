---
worth: maybe
where: crates/ngterm-session/src/server/snapshot.rs:192
added: 2026-12-27
---
# An attach under a full-screen program copies every Kitty image that the server stores

To read the primary screen under the alternate one, `primary_screen` encodes the terminal and decodes it into a copy.
The encoder of libghostty-vt has no option that leaves the images out. Thus it writes the pixels of both screens and
calculates their checksums, and the decoder then discards them. The pane holds its lock during that time, so the output
of the session waits. The snapshot that the client gets does not become larger.

Measured on 2026-12-27 in a release build at 120x40, with a full-screen program open:

| stored images | capture |
|---|---|
| none | 0.7 ms |
| 16 MB | 25 to 30 ms |
| 63 MB (one screen full) | 135 ms |
| 125 MB (both screens full) | 250 to 300 ms |

The repair is an encoder option in libghostty-vt, or a formatter that reads a screen that is not shown. Each one is a
patch in `build/patches/ghostty-vt/` with new bindings. That is too large for the review of this change, and the delay
occurs one time for each attach or resync.
