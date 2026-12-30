import Foundation
import NgtermCore

/// Why a page did not get what it asked for, in the core's words.
internal enum PageReason {
    private static let domain = "ngterm-page"
    private static let code = 1

    /// The words of `error`, the failure of a read or a request.
    internal static func words(of error: any Error) -> String {
        if case PageError.Refused(let reason) = error {
            return reason
        }
        return error.localizedDescription
    }

    /// `error` as the web view takes the failure of a read: the page's load then fails with the core's words.
    internal static func loadError(of error: any Error) -> NSError {
        NSError(domain: domain, code: code, userInfo: [NSLocalizedDescriptionKey: words(of: error)])
    }
}
