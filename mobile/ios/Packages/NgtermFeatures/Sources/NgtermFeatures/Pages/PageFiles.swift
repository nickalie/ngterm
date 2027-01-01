import Foundation
import NgtermCore
import WebKit

/// Serves what a page reads at one of its own schemes from its machine, through the core: its files, or the text of its
/// HTML file, which each load of the page reads again.
@MainActor
internal final class PageFiles: NSObject, WKURLSchemeHandler {
    private static let found = 200

    private let page: String
    private let core: any PageCoreClient
    private let policy: String?
    // the reads under way, by their task: a task that WebKit stopped takes no more calls
    private var reads: [ObjectIdentifier: Task<Void, Never>] = [:]

    /// The files of the page `page`, read through `core`.
    ///
    /// Each answer carries the Content-Security-Policy `policy`, if there is one.
    internal init(page: String, core: any PageCoreClient, policy: String?) {
        self.page = page
        self.core = core
        self.policy = policy
    }

    private static func response(to url: URL, with file: PageFile, policy: String?) -> URLResponse? {
        var headers = [
            "Content-Type": file.mimeType,
            "Content-Length": "\(file.bytes.count)",
            "Cache-Control": "no-store",
        ]
        headers["Content-Security-Policy"] = policy
        return HTTPURLResponse(url: url, statusCode: found, httpVersion: "HTTP/1.1", headerFields: headers)
    }

    internal func webView(_: WKWebView, start task: any WKURLSchemeTask) {
        guard let url = task.request.url else {
            task.didFailWithError(URLError(.badURL))
            return
        }
        let id = ObjectIdentifier(task)
        reads[id] = Task { [page, core, policy] in
            let answer: Result<PageFile, any Error>
            do {
                answer = .success(try await core.pageResource(pageId: page, address: url.absoluteString))
            } catch {
                answer = .failure(error)
            }
            guard reads.removeValue(forKey: id) != nil else {
                return
            }
            switch answer {
            case .success(let file):
                guard let response = Self.response(to: url, with: file, policy: policy) else {
                    task.didFailWithError(URLError(.badServerResponse))
                    return
                }
                task.didReceive(response)
                task.didReceive(file.bytes)
                task.didFinish()

            case .failure(let error):
                task.didFailWithError(PageReason.loadError(of: error))
            }
        }
    }

    internal func webView(_: WKWebView, stop task: any WKURLSchemeTask) {
        reads.removeValue(forKey: ObjectIdentifier(task))?.cancel()
    }

    deinit {
        // the web view stops its tasks as it goes
    }
}
