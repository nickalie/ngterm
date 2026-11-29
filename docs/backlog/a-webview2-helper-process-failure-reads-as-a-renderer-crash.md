---
worth: maybe
where: crates/ngterm-gpui/src/html_overlay/webview2/native.rs:753
added: 2026-11-29
---
# A WebView2 helper process failure reads as a renderer crash

The `ProcessFailed` handler in `webview2/native.rs` reports `Report::ProcessFailed { browser: false }` for each kind
that is not `COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED`. Thus a GPU, utility, sandbox helper or iframe
renderer exit, and `RENDER_PROCESS_UNRESPONSIVE`, arrive as a main renderer exit. For these kinds the main document
stays on screen, but `page.rs` clears `shown_url` and the shown document of `Latest`, and fails the load with
`LoadEvent::Terminated`. A later navigation that ends `OPERATION_CANCELED` before it commits then stays in Loading over
a live page (see `a-webview2-navigation-cancelled-before-commit-with-no-document-stays-loading.md`).

Possible fix: report a renderer loss only for `COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED` (and the browser
case). Ignore the kinds that keep the main document, or give them their own `Report`. Decide what an unresponsive
renderer does (upstream's `WKWebView` has no equal). The change is Windows-only native code: it needs a Windows build
and the process failure test in `webview2/native_tests.rs`.

Reported in the revmux review of task #1196 (Windows log page reload), round 4.
