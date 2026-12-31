---
worth: maybe
where: crates/ngterm-gpui/src/html_overlay/documents.rs:235
added: 2026-12-31
---
# On Windows and macOS, a clicked HTML page of another machine that refreshes itself shows its old text

A clicked HTML file can load itself again, for example with `<meta http-equiv="refresh">` or a form. If the file is on
this machine, each such load reads it again (`Page::read_text_again`). If another machine opened the page
(`ReplicaContent::Document`), WebView2 and WKWebView get the text that the app read last. `session overlay reload` gets
the new text. On Linux, each load reads the file on the other machine again (`registry::serve_text`).

The reason: the text protocol of these two systems answers at once, from text that the app stores before the load. A read
on another machine needs time, and the navigation callback runs on the main thread, so it cannot wait there.

Such a page runs no script, and the page is never empty, so this is a small fault. It was there before the change of
task #2800.

Possible fix: answer the text protocol later, from a worker, as the protocol of the pages of another machine does
(`Job::ReplicaRead`).

Reported in the redesign of the fixes of task #2800 (a local page that loads itself becomes empty).
