import SwiftUI

/// An attached session's More menu, in its toolbar (mobile/android's `SessionMenu`): the items of
/// ``SessionModel/menu(hasWindows:)``, as Compose text, Detach at once, Duplicate session (the copy opens in control;
/// no tap unless `canDuplicate`), Open in New Window, Chat view, and End session, which the view confirms first.
internal struct SessionMenu: View {
    internal let name: String
    internal let items: [SessionModel.MenuItem]
    internal let onCompose: @MainActor () -> Void
    internal let onDetach: @MainActor () -> Void
    internal let canDuplicate: Bool
    internal let onDuplicate: @MainActor () -> Void
    internal let onNewWindow: (@MainActor () -> Void)?
    internal let chatView: ChatViewChoice
    internal let onEnd: @MainActor () -> Void

    internal var body: some View {
        Menu {
            ForEach(items, id: \.self) { item in
                menuItem(item)
            }
        } label: {
            Label(String(localized: "More for \(name)"), systemImage: "ellipsis")
        }
        .accessibilityIdentifier("session-menu")
    }

    @ViewBuilder
    private func menuItem(_ item: SessionModel.MenuItem) -> some View {
        switch item {
        case .compose:
            Button(String(localized: "Compose text"), systemImage: "square.and.pencil", action: onCompose)
                .accessibilityIdentifier("session-compose")

        case .detach:
            Button(String(localized: "Detach"), systemImage: "eject", action: onDetach)
                .accessibilityIdentifier("session-detach")

        case .duplicate:
            DuplicateButton(action: onDuplicate)
                .disabled(!canDuplicate)
                .accessibilityIdentifier("session-duplicate")

        case .newWindow:
            if let onNewWindow {
                Button(
                    String(localized: "Open in New Window"),
                    systemImage: "macwindow.badge.plus",
                    action: onNewWindow
                )
                .accessibilityIdentifier("session-new-window")
            }

        case .chatView:
            ChatViewToggle(choice: chatView)

        case .end:
            Divider()
            Button(String(localized: "End session"), systemImage: "xmark.circle", role: .destructive, action: onEnd)
                .accessibilityIdentifier("session-end")
        }
    }
}
