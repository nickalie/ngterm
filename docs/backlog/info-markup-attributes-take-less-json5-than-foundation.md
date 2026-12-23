---
worth: no
where: crates/ngterm-core/src/session_info/json5.rs
added: 2026-12-23
---
# Info markup attributes take less JSON5 than Foundation

`session info --markdown` reads the attributes of `^[text](color: "red")` as the JSON5 decoder of Foundation does, but
it refuses these rare forms with the "invalid info markdown" text. By its open source, Foundation takes them:

- a comment between the attributes, and a vertical tab as white space;
- a Unicode escape, a combining mark or a joiner in a key without quotes;
- a backslash before a line break in a string. In a color the line is refused in the two builds, with a different text.
- `color: null` and `dim: null`. Only the Linux parser of upstream (`PortableMarkdown.swift`) shows this. No run on the
  macOS app proves it.

No caller has a reason to write them, the refusal is clear, and ngterm never shows a wrong style. A full port of the
scanner was larger than the feature. Found by the review of task 2327.
