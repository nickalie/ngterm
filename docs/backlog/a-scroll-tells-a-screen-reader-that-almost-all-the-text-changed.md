---
worth: later
where: vendor/accesskit_atspi_common/src/adapter.rs:121
added: 2026-12-29
---
# A scroll tells a screen reader that almost all the text of the terminal changed

When output scrolls a pane, AT-SPI gets one `TextRemoved` and one `TextInserted` event with almost the full viewport
each. `emit_text_change_if_needed_parent` removes only the common start and the common end of the two texts. Ghostty's
`chooseDiff` (`src/a11y/offsets.zig`) also finds a shift of full lines. It reports only the lines that leave at the top
and the lines that arrive at the bottom.

The text, the caret and the selection that a reader asks for are correct. Only the events are too large. The review of
the terminal text for screen readers (task #2514, round 1) read this in the code.

Not known: what a reader then speaks. Examine it with Orca: run a program that prints line after line, and listen. If
Orca speaks the full screen again after each scroll, this is worth a fix: port `scrollK` and `chooseDiff` into the
vendored crate with a new patch in `build/patches/accesskit_atspi_common/`, and use the `diff:` cases of `offsets.zig`
as its tests. UI Automation and NSAccessibility have their own adapters, which nobody examined for this.
