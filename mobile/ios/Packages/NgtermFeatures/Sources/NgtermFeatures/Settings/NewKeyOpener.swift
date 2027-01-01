import SwiftUI

/// Calls `onOpen` with a key just made or brought, once Settings' stack can take its page.
///
/// It calls again if the page went before it was up: the key stays in ``SettingsModel/newKey`` until its page is.
internal struct NewKeyOpener: ViewModifier {
    internal let model: SettingsModel
    internal let navigation: SettingsNavigation
    internal let onOpen: @MainActor (String) -> Void

    // the new key that waits for its page, while the top of the stack is up
    private var waiting: String? {
        navigation.isSettled ? model.newKey : nil
    }

    internal func body(content: Content) -> some View {
        content.onChange(of: waiting) { _, keyId in
            if let keyId, !navigation.isTopLeaving {
                onOpen(keyId)
            }
        }
    }
}
