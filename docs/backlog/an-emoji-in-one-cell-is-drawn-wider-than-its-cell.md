---
worth: yes
where: crates/ngterm-gpui/src/terminal/element.rs:691
added: 2026-12-27
---
# An emoji in one cell is drawn wider than its cell

With `grapheme-width-method = legacy`, or after a program sends `CSI ?2027l`, a base with U+FE0F keeps one cell. The
text of that cell still has U+FE0F, so on Linux the color font draws the cluster. `paint_one` paints it at the full
font size. Noto Color Emoji is about 1.25 em wide and a cell of JetBrains Mono is 0.6 em wide. Thus U+26A0 U+FE0F before
`Text` covers about one more cell and touches the `T`. With the default method, `unicode`, the cluster has two cells
and there is no defect.

Ghostty takes the same font, but its renderer makes the symbol fit its cells (`src/renderer/generic.zig`,
`.size = .fit`).

Suggested fix: carry the number of cells in `Cluster` and `PlacedGlyph`, and make the font size of `paint_emoji` smaller
when the glyph is wider than its cells.

Not fixed in the review of Task 7 of `docs/plans/20261226-ghostty-sync-58deb5fb9.md`: the font and the glyph are correct,
and the fit to the cells is a new part of the renderer. The review found it in the source. Nobody saw it on a screen.
