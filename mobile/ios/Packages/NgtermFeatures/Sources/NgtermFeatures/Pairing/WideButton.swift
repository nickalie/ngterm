import NgtermDesign
import SwiftUI

/// A pairing page's quieter action, as wide as the prominent one over it and at least 44 pt tall.
internal struct WideButton: View {
    internal let title: String
    internal let action: @MainActor () -> Void

    internal var body: some View {
        Button {
            action()
        } label: {
            Text(title)
                .frame(maxWidth: .infinity, minHeight: Spacing.hitTarget)
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
    }

    /// The action `title`.
    internal init(_ title: String, action: @escaping @MainActor () -> Void) {
        self.title = title
        self.action = action
    }
}
