---
worth: later
where: crates/ngterm-mobile/src/api/pane.rs:682
added: 2026-12-29
---
# A phone counts a release as typed input under the Kitty protocol

A phone tells the origin of each key that sent bytes (`Pane::key` in ngterm-mobile, `Command::Typed`), and the origin
applies its Badge reset rule to it. A program that asks for the event types or for all keys (Kitty flags 2 and 8) also
gets the release of a key, a lone modifier and a lock key. With a hardware keyboard, the phone then counts them as typed
input: Shift alone clears the Badge under the `firstKey` rule, and the release of Enter is a second `Submit`.

Not fixed: the fault was there before task #2511. That task sends key records to a Windows origin, and a record does not
have this fault: `ngterm_term::Pane::key` answers as the legacy encodings do. The task must not change what a phone does
with a macOS or Linux origin. A fix needs the same answer for the Kitty encodings, for a phone only: a desktop scrolls
to the bottom on each key that sent bytes, as Ghostty does.

Found in the redesign of the review fixes of task #2511.
