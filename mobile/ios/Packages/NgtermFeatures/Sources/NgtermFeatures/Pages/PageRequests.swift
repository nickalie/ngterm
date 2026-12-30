import Foundation
import NgtermCore
import WebKit

/// The bridge's handler: it passes the request of a page's main frame to the core, and the core's answer back.
@MainActor
internal final class PageRequests: NSObject, WKScriptMessageHandlerWithReply {
    private let page: String
    private let core: any PageCoreClient

    /// The requests of the page `page`, answered by `core`.
    internal init(page: String, core: any PageCoreClient) {
        self.page = page
        self.core = core
    }

    internal func userContentController(
        _: WKUserContentController,
        didReceive message: WKScriptMessage
    ) async -> (Any?, String?) {
        guard let body = PageMessage.json(of: message) else {
            return (nil, "only the main frame may call the bridge")
        }
        do {
            let answer = try await core.pageRequest(pageId: page, body: body)
            return (try JSONSerialization.jsonObject(with: Data(answer.utf8), options: .fragmentsAllowed), nil)
        } catch {
            return (nil, PageReason.words(of: error))
        }
    }

    deinit {
        // nothing to release
    }
}
