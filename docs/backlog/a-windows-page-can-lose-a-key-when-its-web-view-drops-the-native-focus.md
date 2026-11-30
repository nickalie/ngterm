---
worth: yes
where: crates/ngterm-gpui/src/html_overlay/registry.rs:1320
added: 2026-11-30
---
# A Windows page can lose a key when its web view drops the native focus

A Windows probe for task #201 recorded one state that nobody explained. The WebView2 control lost the native focus,
and `GetFocus` was the parent hwnd, but the page element still had the GPUI focus. The next key went through the
`registry::key_down` recovery, and one key was lost. The probe log does not show if Chromium paint holding was on at
that time, so it is not known if main (paint holding off since d2a301efc) can still get into this state.

If it can, `test_keys_typed_over_a_page_nobody_clicked_reach_the_page` can fail at intervals on Windows, because it
waits for the exact title `page-typed`. A dropped WIP fix reclaimed the keyboard when `GetFocus` is the parent hwnd,
but no test showed the fault. First find a reliable test that puts the page in this state on the current code, then
fix it. Found in the revmux review of task #201, round 1.
