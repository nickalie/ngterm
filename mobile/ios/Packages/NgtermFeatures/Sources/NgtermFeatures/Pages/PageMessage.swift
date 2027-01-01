import Foundation
import WebKit

/// Reads what a page's script posted.
internal enum PageMessage {
    /// The body of `message` as JSON; `nil` for one of another frame than the main one, and for no JSON object.
    @MainActor
    internal static func json(of message: WKScriptMessage) -> String? {
        guard message.frameInfo.isMainFrame else {
            return nil
        }
        return json(body: message.body)
    }

    /// `body` as JSON; `nil` for one that is no JSON object.
    internal static func json(body: Any) -> String? {
        guard body is [String: Any], JSONSerialization.isValidJSONObject(body),
            let data = try? JSONSerialization.data(withJSONObject: body)
        else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }
}
