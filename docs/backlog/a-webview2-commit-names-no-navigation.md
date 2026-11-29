---
worth: maybe
where: crates/ngterm-gpui/src/html_overlay/webview2/native.rs:740
added: 2026-11-29
---
# A WebView2 commit names no navigation

`Report::Committed` has no navigation id: the `ContentLoading` handler in `webview2/native.rs` does not read
`NavigationId` from its arguments. Thus `Page::committed` marks the latest main-frame navigation as committed for each
commit. If the commit of one navigation arrives after the start of a newer one, the page reads the newer one as
committed and does not keep the shown document. If the newer one then ends cancelled with no commit, the load can stay
in Loading.

No one saw `WebView2` send events in this order. Possible fix: send the navigation id of `ContentLoading` in
`Report::Committed` on `WebView2`, and mark the latest navigation committed only when the ids are the same.
`WKWebView` has no navigation id at its commit, so it keeps the current rule. The change needs a Windows build and test.

Reported in the revmux review of task #1196 (Windows log page reload), round 2.
