---
worth: yes
where: crates/ngterm-mobile/src/chat/tests/matchers.rs:862
added: 2026-12-02
---
# A mobile chat matcher test fails now and then

Seen 2026-12-02 on the branch of task #1324, which changes nothing in `chat`:
`chat::tests::matchers::a_draft_with_blank_lines_option_shaped_lines_or_long_wrapped_lines_is_read_whole` failed in 2
of 9 runs of `cargo test -p ngterm-mobile --lib`, at the `codex-100x40 working` case with the draft
`"First paragraph.\n\n\nThird, after two blank lines.\n"`. The other runs passed. The cause is not known yet: find
what in the read of the Codex working screen is not deterministic, and fix it; do not rerun it away.
