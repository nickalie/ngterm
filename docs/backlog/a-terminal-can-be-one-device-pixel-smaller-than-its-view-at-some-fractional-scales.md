---
worth: no
where: crates/ngterm-gpui/src/terminal/element.rs:519
added: 2027-01-01
---
# A terminal can be one device pixel smaller than its view at some fractional scales

GPUI puts a view on whole device pixels and divides its size by the scale. `device_from` multiplies by the scale again
and rounds down. At some scales the f32 result is a little less than the whole number. For example, `124 / 1.75 * 1.75`
gives 123.99999, thus the terminal has 123 device pixels and not 124. A pane that has room for its last row or column
with no pixel to spare then has one row or column less.

Possible fix: permit that error before `device_from` rounds down, for example `(logical * scale + 0.01).floor()`.

A program in a pane reads the real size of its grid, thus it loses no text. A HUD panel does not depend on this size:
its terminal takes the grid that the core measured (`HudState::grid`). Found in round 2 of the review of task #2317.
