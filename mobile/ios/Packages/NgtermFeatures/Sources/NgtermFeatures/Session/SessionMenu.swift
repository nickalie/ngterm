import SwiftUI

/// An attached session's More menu, in its toolbar (mobile/android's `SessionMenu`): Detach at once, Duplicate
/// session (the copy opens in control; no tap unless `canDuplicate`), Open in New Window where the device has windows,
/// Chat view, and End session, which the view confirms first.
///
/// A session that ended (`isEnded`) has no Duplicate session or Chat view, as its row menu has none.
internal struct SessionMenu: View {
    internal let name: String
    internal let isEnded: Bool
    internal let onDetach: @MainActor () -> Void
    internal let canDuplicate: Bool
    internal let onDuplicate: @MainActor () -> Void
    internal let onNewWindow: (@MainActor () -> Void)?
    internal let chatView: ChatViewChoice
    internal let onEnd: @MainActor () -> Void

    internal var body: some View {
        Menu {
            Button(String(localized: "Detach"), systemImage: "eject", action: onDetach)
                .accessibilityIdentifier("session-detach")
            if !isEnded {
                DuplicateButton(action: onDuplicate)
                    .disabled(!canDuplicate)
                    .accessibilityIdentifier("session-duplicate")
            }
            if let onNewWindow {
                Button(
                    String(localized: "Open in New Window"),
                    systemImage: "macwindow.badge.plus",
                    action: onNewWindow
                )
                .accessibilityIdentifier("session-new-window")
            }
            if !isEnded {
                ChatViewToggle(choice: chatView)
            }
            Divider()
            Button(String(localized: "End session"), systemImage: "xmark.circle", role: .destructive, action: onEnd)
                .accessibilityIdentifier("session-end")
        } label: {
            Label(String(localized: "More for \(name)"), systemImage: "ellipsis")
        }
        .accessibilityIdentifier("session-menu")
    }
}
