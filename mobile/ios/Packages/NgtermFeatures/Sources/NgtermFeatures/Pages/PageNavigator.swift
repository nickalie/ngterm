import Foundation
import NgtermCore
import WebKit

/// Asks the core about each navigation of a page before it loads anything, and reports how the main frame's loads go,
/// to ``PageLoads`` too.
///
/// It refuses a download, and it lets no app of the phone take a link that the page follows.
@MainActor
internal final class PageNavigator: NSObject, WKNavigationDelegate {
    private static let schemes: Set<String> = ["http", "https"]
    private static let attached = "attachment"
    // WebKit's error for a load that a policy's answer ended, which has no name in its API
    private static let webKitErrors = "WebKitErrorDomain"
    private static let interrupted = 102

    private let page: String
    private let core: any PageCoreClient
    private let loads: PageLoads
    private let offer: @MainActor (String) -> Void
    // the address of a followed link that this class loads itself, which the core has allowed already
    private var followed: URL?

    /// The navigations of the page `page`, decided by `core` and followed by `loads`; `offer` gets each address that
    /// the user may open in the browser.
    internal init(
        page: String,
        core: any PageCoreClient,
        loads: PageLoads,
        offer: @escaping @MainActor (String) -> Void
    ) {
        self.page = page
        self.core = core
        self.loads = loads
        self.offer = offer
    }

    /// Whether `response` is a file to download, which a page never gets.
    internal static func isDownload(_ response: URLResponse) -> Bool {
        let disposition = (response as? HTTPURLResponse)?.value(forHTTPHeaderField: "Content-Disposition")
        return disposition?.lowercased().hasPrefix(attached) == true
    }

    /// What to report of a load that failed with `error`.
    internal static func report(of error: any Error) -> PageReport {
        let failure = error as NSError
        if failure.domain == NSURLErrorDomain, failure.code == NSURLErrorCancelled {
            return .cancelled
        }
        if failure.domain == webKitErrors, failure.code == interrupted {
            return .interrupted(reason: error.localizedDescription)
        }
        return .failed(reason: error.localizedDescription)
    }

    // the entry of `list` nearest to its current one whose document is at `url`
    private static func step(to url: URL, in list: WKBackForwardList) -> WKBackForwardListItem? {
        // WebKit moves to an entry before it loads it, and stays there when the load fails
        if let current = list.currentItem, document(current.url) == document(url) {
            return current
        }
        let steps = Array(list.backList.reversed().enumerated()) + Array(list.forwardList.enumerated())
        return steps.filter { document($0.element.url) == document(url) }.min { $0.offset < $1.offset }?.element
    }

    private static func document(_ url: URL) -> Substring {
        url.absoluteString.prefix { $0 != "#" }
    }

    /// Asks again for the address that the page did not get, as it did at first; `false` when there is none.
    internal func retry(in web: WKWebView) -> Bool {
        guard let refused = loads.refused else {
            return false
        }
        if refused.isStep, let step = Self.step(to: refused.url, in: web.backForwardList) {
            web.go(to: step)
        } else {
            // the core allowed it at the user's tap, and no tap comes with this load
            followed = refused.url
            web.load(URLRequest(url: refused.url))
        }
        return true
    }

    internal func webView(
        _ web: WKWebView,
        decidePolicyFor action: WKNavigationAction
    ) async -> WKNavigationActionPolicy {
        guard !action.shouldPerformDownload, let url = action.request.url else {
            return .cancel
        }
        let target: PageTarget = action.targetFrame.map { $0.isMainFrame ? .mainFrame : .subframe } ?? .newWindow
        if target == .mainFrame, followed == url {
            followed = nil
            loads.allows(action.request, by: action.navigationType, in: web)
            return .allow
        }
        let isFollowed = action.navigationType == .linkActivated
        let answer = await core.pageNavigation(
            pageId: page,
            address: url.absoluteString,
            target: target,
            clicked: isFollowed
        )
        switch answer {
        case .allow:
            guard target == .mainFrame else {
                return .allow
            }
            guard isFollowed, leavesSite(url, of: web) else {
                loads.allows(action.request, by: action.navigationType, in: web)
                return .allow
            }
            // the system would let an app that claims the address take a followed link: load it here instead
            followed = url
            web.load(action.request)
            return .cancel

        case .refuse:
            return .cancel

        case .offer(let address):
            offer(address)
            return .cancel
        }
    }

    internal func webView(
        _ web: WKWebView,
        decidePolicyFor response: WKNavigationResponse,
        // swiftlint:disable:next unneeded_escaping - WebKit declares its callback so
        decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void
    ) {
        let isShown = response.canShowMIMEType && !Self.isDownload(response.response)
        if response.isForMainFrame {
            report(.responded(shows: isShown))
            if isShown {
                loads.comes(response.response, in: web)
            }
        }
        decisionHandler(isShown ? .allow : .cancel)
    }

    internal func webView(_ web: WKWebView, didStartProvisionalNavigation navigation: WKNavigation?) {
        loads.starts(navigation, in: web)
        report(.started)
    }

    internal func webView(_ web: WKWebView, didCommit navigation: WKNavigation?) {
        loads.commits(navigation, in: web)
        report(.committed)
    }

    internal func webView(_: WKWebView, didFinish _: WKNavigation?) {
        report(.finished)
    }

    internal func webView(_: WKWebView, didFail _: WKNavigation?, withError error: any Error) {
        report(Self.report(of: error))
    }

    internal func webView(
        _ web: WKWebView,
        didFailProvisionalNavigation navigation: WKNavigation?,
        withError error: any Error
    ) {
        let outcome = Self.report(of: error)
        loads.fails(navigation, outcome, in: web)
        report(outcome)
    }

    internal func webViewWebContentProcessDidTerminate(_ web: WKWebView) {
        loads.processEnded(in: web)
        report(.processEnded)
    }

    private func leavesSite(_ url: URL, of web: WKWebView) -> Bool {
        Self.schemes.contains(url.scheme?.lowercased() ?? "") && url.host() != web.url?.host()
    }

    private func report(_ report: PageReport) {
        // a core that has stopped hears nothing
        try? core.pageReport(pageId: page, report: report)
    }

    deinit {
        // nothing to release
    }
}
