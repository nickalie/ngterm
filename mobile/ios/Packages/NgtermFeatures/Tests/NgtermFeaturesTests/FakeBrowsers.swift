import NgtermCore

@testable import NgtermFeatures

/// Makes the ``FakeBrowser`` of each page of a ``TestGraph``, and keeps them by the page's id.
@MainActor
internal final class FakeBrowsers {
    /// The last one made for each page.
    internal private(set) var made: [String: FakeBrowser] = [:]

    /// A browser for `page`.
    internal func make(
        _ page: RemotePage,
        offer: @escaping @MainActor (String) -> Void,
        close: @escaping @MainActor () -> Void
    ) -> FakeBrowser {
        let browser = FakeBrowser(ground: page.background, offer: offer, closeItself: close)
        made[page.id] = browser
        return browser
    }

    deinit {
        // nothing to release
    }
}
