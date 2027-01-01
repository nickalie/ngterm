---
worth: no
where: vendor/gpui-pre-wgpu/src/cosmic_text_system.rs (add_font_span)
added: 2027-01-01
---
# A joined word with letters of two fonts loses its joins

On Linux, take a font that has the basic Arabic letters but not U+067E (peh), and a second font that has it. The word
`سپاس` then has its letters in their isolated forms next to the peh. This occurs in two cases:

- the second font is a fallback of the config, at each weight;
- the first font is variable, the text is not at the weight of its face (for example a bold text), and the second font is
  a font of the system. At the weight of the face, the letters join.

The letters also lose their joins where the weight changes in the word, if its font has a `wght` axis. An example is a
name in the sidebar while the search shows a part of it in semibold. A static font of the system keeps the joins there.

Cause: the text system gives each such letter to its font through a span. cosmic-text shapes each span with another font
or weight as a text of its own, and harfrust gets no context from the letters next to it.

Not fixed: a font with only some letters of a joined script is rare, and so is a change of the weight in such a word.
The correction must shape the whole word with each of its fonts and then put the glyphs together. cosmic-text does not
give that function, thus the patch must call harfrust itself. The review of task 2446 found this case.
