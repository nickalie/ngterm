import UIKit
import WebKit

/// Refuses what a page may ask for beside its content, as the desktop does, and hands on its wish to close.
///
/// A page gets no new window, no answer to a dialog, no file, no camera or microphone and no motion sensors, and a long
/// press on a link or an image brings no menu of the system's, which could open it, download it or keep it.
@MainActor
internal final class PageRefusals: NSObject, WKUIDelegate {
    private let close: @MainActor () -> Void

    /// The answers to a page's wishes; `close` runs when the page calls `window.close()`.
    internal init(close: @escaping @MainActor () -> Void) {
        self.close = close
    }

    internal func webViewDidClose(_: WKWebView) {
        close()
    }

    // swiftlint:disable unneeded_escaping discouraged_optional_collection - WebKit declares its callbacks so
    internal func webView(
        _: WKWebView,
        createWebViewWith _: WKWebViewConfiguration,
        for _: WKNavigationAction,
        windowFeatures _: WKWindowFeatures
    ) -> WKWebView? {
        nil
    }

    internal func webView(
        _: WKWebView,
        runJavaScriptAlertPanelWithMessage _: String,
        initiatedByFrame _: WKFrameInfo,
        completionHandler: @escaping @MainActor () -> Void
    ) {
        completionHandler()
    }

    internal func webView(
        _: WKWebView,
        runJavaScriptConfirmPanelWithMessage _: String,
        initiatedByFrame _: WKFrameInfo,
        completionHandler: @escaping @MainActor (Bool) -> Void
    ) {
        completionHandler(false)
    }

    internal func webView(
        _: WKWebView,
        runJavaScriptTextInputPanelWithPrompt _: String,
        defaultText _: String?,
        initiatedByFrame _: WKFrameInfo,
        completionHandler: @escaping @MainActor (String?) -> Void
    ) {
        completionHandler(nil)
    }

    internal func webView(
        _: WKWebView,
        runOpenPanelWith _: WKOpenPanelParameters,
        initiatedByFrame _: WKFrameInfo,
        completionHandler: @escaping @MainActor ([URL]?) -> Void
    ) {
        completionHandler(nil)
    }

    internal func webView(
        _: WKWebView,
        requestMediaCapturePermissionFor _: WKSecurityOrigin,
        initiatedByFrame _: WKFrameInfo,
        type _: WKMediaCaptureType,
        decisionHandler: @escaping @MainActor (WKPermissionDecision) -> Void
    ) {
        decisionHandler(.deny)
    }

    internal func webView(
        _: WKWebView,
        requestDeviceOrientationAndMotionPermissionFor _: WKSecurityOrigin,
        initiatedByFrame _: WKFrameInfo,
        decisionHandler: @escaping @MainActor (WKPermissionDecision) -> Void
    ) {
        decisionHandler(.deny)
    }

    internal func webView(
        _: WKWebView,
        contextMenuConfigurationForElement _: WKContextMenuElementInfo,
        completionHandler: @escaping @MainActor (UIContextMenuConfiguration?) -> Void
    ) {
        completionHandler(nil)
    }

    // swiftlint:enable unneeded_escaping discouraged_optional_collection

    deinit {
        // nothing to release
    }
}
