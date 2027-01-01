import UIKit

/// The controller of ``ScreenPresence``.
///
/// Its view is empty. It says when the screen that holds it is up, and when that screen starts to go.
internal final class ScreenPresenceController: UIViewController {
    /// Called with true when the screen is up, and with false when it starts to go.
    internal var onChange: (@MainActor (ScreenPresenceController, Bool) -> Void)?
    // kept from when the screen came up: a screen that is popped has no `navigationController`
    private weak var stack: UINavigationController?

    /// Whether the stack has taken the screen off its top, which it does before `viewWillDisappear`.
    internal var isLeaving: Bool {
        guard let top = stack?.topViewController else {
            return false
        }
        return !view.isDescendant(of: top.view)
    }

    override internal func viewDidLoad() {
        super.viewDidLoad()
        view.isUserInteractionEnabled = false
        view.accessibilityElementsHidden = true
    }

    override internal func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        stack = navigationController
        onChange?(self, true)
    }

    override internal func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        onChange?(self, false)
    }

    deinit {
        // nothing to release: SwiftUI drops the controller with the screen
    }
}
