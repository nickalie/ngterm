---
worth: maybe
where: crates/ngterm-gpui/src/html_overlay/webview2/page.rs:189
added: 2026-11-29
---
# A first WebView2 navigation cancelled before it commits stays in Loading

When no document shows, a latest main-frame navigation that ends `OPERATION_CANCELED` before it commits settles as
`LoadEvent::Cancelled`. `LoadTracker` gives no outcome for it, so the page stays in Loading. This can occur for a first
load that gets no document (a refused download, a 204 response). Upstream's `WKWebView` reports a policy interruption
there, and `LoadTracker` fails a load with no commit.

Possible fix: when the latest navigation ends cancelled with no commit and no document shows, send
`LoadEvent::Interrupted(error_text(status))`. Before the change, confirm on Windows that `WebView2` sends the start of a
newer navigation before the cancelled end of the one it replaces, and which status a no-document response ends with. If
the order is different, the change fails a fast reload. The change needs a Windows build and test.

Reported in the revmux review of task #1196 (Windows log page reload), round 3.
