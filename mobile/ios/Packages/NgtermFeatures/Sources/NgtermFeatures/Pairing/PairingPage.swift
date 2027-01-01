import NgtermDesign
import SwiftUI

/// A page of the pairing sheet: its parts in one readable column that scrolls, on the grouped ground.
internal struct PairingPage<Content: View>: View {
    @ViewBuilder internal let content: () -> Content

    internal var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.xLarge) {
                content()
            }
            .frame(maxWidth: OnboardingLayout.width, alignment: .leading)
            .padding(.horizontal, Spacing.xLarge)
            .padding(.vertical, Spacing.large)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Color(uiColor: .systemGroupedBackground))
        .accessibilityIdentifier("pairing-page")
    }
}
