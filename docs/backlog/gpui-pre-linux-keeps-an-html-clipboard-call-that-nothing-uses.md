---
worth: yes
where: build/patches/gpui-pre-linux/0001-native-key-events.patch:9
added: 2027-01-01
---
# The patch of `gpui-pre-linux` keeps an HTML clipboard call that nothing uses

`with_clipboard_html`, `ClipboardHtml` and the pending HTML of the Wayland and X11 clipboards have no caller. Each copy
with HTML uses `write_clipboard_representations` (`write_html` in
`crates/ngterm-gpui/src/terminal/selection_clipboard.rs`). The unused code has no effect on a user.

To remove it, take `src/linux/clipboard_html.rs`, `set_text_with_html` and the `html` fields out of the patches 0001 and
0008, correct the exports in the context of 0003, and run `scripts/vendor-gpui.sh`. Keep `HTML_MIME_TYPE` only if other
code uses it. Then run the clipboard tests of the vendored crate and `crates/ngterm-gpui/tests/clipboard_html.rs`.

Not fixed in the change that removed the last caller: the edit of three patches is larger than the fix.
