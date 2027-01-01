---
worth: no
where: vendor/gpui-pre-wgpu/src/cosmic_text_system.rs:1325
added: 2027-01-01
---
# An emoji of an italic text can be upright if the font has only an oblique face

On Linux, `presentation_face` orders the faces of a family with `style_distance`. For an italic text, that order gives
an oblique face and an upright face the same distance. The first one in the font database then draws the emoji. All
other characters of the family come from the face that fontdb gives (`face_of_style`), which is the oblique one.

It needs a text font after the first `font-family` that has its own glyph of an emoji by default, and a slanted face
with the OBLIQUE bit and not the ITALIC bit. A test with small fonts showed it: with `font-family = JetBrains Mono` and
then such a font, an italic U+2764 is oblique and an italic U+1F600 is upright.

Suggested fix: give `style_distance` the order of the styles of fontdb: for an italic text, Italic, Oblique, Normal.

Not fixed in the review of task 2789: the order is older than that task, and the glyph is from the correct font. A full
copy of the order of fontdb was larger than the defect.
