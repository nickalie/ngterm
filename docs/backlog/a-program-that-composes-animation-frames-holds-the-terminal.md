---
worth: later
where: crates/ngterm-term/src/pane.rs:1743
added: 2026-12-31
---
# A flood of composed animation frames, or of line feeds under images, holds the terminal for a long time

`write_vt` feeds up to 64 KiB of output in one hold of the VT lock. A Kitty command that composes two frames of an image
(`a=c`) is about 22 bytes, and the library then blends all the pixels of the image. The budget for each write in
`crates/ngterm-ghostty-vt/src/memory.rs` counts the memory that it takes. A composition takes none, so nothing stops it.

Measured on 2026-12-31 on a Linux host with a debug build: 200 such commands on an image of 2048x2048 held the lock for
9 s. One slice of 64 KiB holds about 2,900 of them. `Pane::resize` waits for that lock, and the Android app calls it on
the main thread. The desktop has the same exposure, and had it before the phones showed images. Only a hostile program
does this: an animation composes a few frames for each picture that it shows.

A slice with no image command can do the same. When a program sets a scroll region that is smaller than the screen, the
library visits all placements of the screen at each line feed in that region. Measured on the same day and host, with
the library as it ships: 65,536 line feeds held the terminal for 19 s with 8000 placements, and for 2 s with 1000.
Without a scroll region, or without placements, there was no such time. A bounded pane keeps at most 8192 placements
(`MAX_IMAGE_PLACEMENTS` in `crates/ngterm-ghostty-vt/src/memory.rs`), and a desktop pane has no such bound.

The repair is a limit on the time of one hold: feed a slice in small parts while the terminal stores placements or the
slice has an image command in it, and let the lock go when the time is over. One Kitty command is the smallest part.
This changes the output loop of all panes on all platforms. It must also make sure that a waiting thread gets the lock,
and that a pane can close in the middle of such output. That was too large for the review of the phone images.
