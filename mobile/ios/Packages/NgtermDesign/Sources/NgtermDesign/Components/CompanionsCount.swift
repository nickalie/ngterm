import SwiftUI

/// How many companions a collapsed session hides, under its status: "3 companions".
public struct CompanionsCount: View {
    private let count: Int

    /// The body of the view.
    public var body: some View {
        // "1 companion", "3 companions"
        Text(AttributedString(localized: "^[\(count) companions](inflect: true)", bundle: .module))
            .font(Typography.detail)
            .rowForeground(Palette.secondaryText.color)
    }

    /// The count of `count` companions.
    public init(_ count: Int) {
        self.count = count
    }
}
