import NgtermCore
import WebKit

/// The handler of the app's own renderer in a page: it reports each post of the page's main frame to the core.
@MainActor
internal final class PagePosts: NSObject, WKScriptMessageHandler {
    private let page: String
    private let core: any PageCoreClient

    /// The posts of the page `page`, reported to `core`.
    internal init(page: String, core: any PageCoreClient) {
        self.page = page
        self.core = core
    }

    internal func userContentController(_: WKUserContentController, didReceive message: WKScriptMessage) {
        if let body = PageMessage.json(of: message) {
            // a core that has stopped hears nothing
            try? core.pageReport(pageId: page, report: .posted(body: body))
        }
    }

    deinit {
        // nothing to release
    }
}
