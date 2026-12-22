---
worth: yes
where: crates/ngterm-pty/src/windows/actor.rs:221
added: 2026-12-22
---
# A C1 character in a Windows paste can lose text at the next Esc

After the first resize of a Windows pane, `HostParser` follows the input parser of the console host. `HostParser::after`
opens a sequence only at the byte 0x1b. The console host also opens one at a C1 character, for example U+009D (UTF-8
`C2 9D`) in text with a wrong encoding.

The case: a program reads VT input and has bracketed paste off. The user pastes text with such a character, then
presses Esc. The Esc goes as win32-input-mode, and the console host drops the text from the C1 character on. With a
bare Esc, the text arrives late, with the next key. A bracketed paste is safe, because its end sends the text on. This
comes from the source of microsoft/terminal (0d7bbd04). No run on Windows showed it.

Possible fix: in `after`, when the byte before is 0xC2 and the byte is 0x80 to 0x9F, set the state that ESC and
`byte - 0x40` give. Add `b"\xc2\x9ddef"` to the `open` list of
`a_key_after_an_open_sequence_stays_bare_until_the_sequence_ends`.

Reported in the revmux review of task #2266, round 4.
