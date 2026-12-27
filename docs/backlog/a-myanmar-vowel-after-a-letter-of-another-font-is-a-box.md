---
worth: no
where: crates/ngterm-gpui/src/terminal/element.rs:618
added: 2026-12-27
---
# A Myanmar vowel after a letter of another font is a box

Print `m` or `1` and then U+102C, with a primary font that has no Myanmar. On Linux the vowel shows as `.notdef`. If the
Myanmar font also has the `m`, the `m` takes that font. Each of the two cells is correct alone.

Cause: harfrust puts each mark into the cluster before it. The Unicode rules, and thus `shape_together`, start a cluster
before some spacing marks, for example U+102C and U+1038. The shaper then gets the two cells as one text.

Not fixed: in real text the vowel follows a Myanmar consonant, which has the same font. A comparison of the fonts at
each of these marks makes normal Burmese text slower. The result was the same before Task 7 of
`docs/plans/20261226-ghostty-sync-58deb5fb9.md`. Its review found this case.
