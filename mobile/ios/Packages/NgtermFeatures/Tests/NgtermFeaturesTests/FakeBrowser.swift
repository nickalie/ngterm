import NgtermCore
import NgtermDesign
import UIKit

@testable import NgtermFeatures

/// What draws a page in a test: a plain view that keeps what it was told.
@MainActor
internal final class FakeBrowser: PageBrowsing {
    /// The view, in the page's own ground.
    internal let view = UIView()
    /// What the page's web view was to do, in order.
    internal private(set) var commands: [PageCommand] = []
    /// Whether an address that the page did not get waits for a Retry.
    internal var hasRefused = false
    /// How often the page was to ask again for what it did not get.
    internal private(set) var retries = 0
    /// Whether the page has ended.
    internal private(set) var isClosed = false
    /// Offers an address to the user, as a page's web view does.
    internal let offer: @MainActor (String) -> Void
    /// Closes the page as its own `window.close()` does.
    internal let closeItself: @MainActor () -> Void

    internal init(
        ground: String,
        offer: @escaping @MainActor (String) -> Void,
        closeItself: @escaping @MainActor () -> Void
    ) {
        self.offer = offer
        self.closeItself = closeItself
        wear(RGB(parsing: ground) ?? .black)
    }

    internal func perform(_ command: PageCommand) {
        commands.append(command)
    }

    internal func wear(_ background: RGB) {
        view.backgroundColor = background.uiColor
    }

    internal func retry() -> Bool {
        retries += 1
        return hasRefused
    }

    internal func close() {
        isClosed = true
    }

    deinit {
        // nothing to release
    }
}
