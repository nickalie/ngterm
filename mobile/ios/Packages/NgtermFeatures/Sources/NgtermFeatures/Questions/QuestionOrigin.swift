import NgtermDesign
import SwiftUI

/// Whose a held question is, and the terminal's text around it on a plate, over the question's title.
internal struct QuestionOrigin: View {
    // more would push the question itself off a phone
    private static let contextLines = 10

    internal let session: String
    internal let context: String?

    private var excerpt: String? {
        let text = context?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return text.isEmpty ? nil : text
    }

    internal var body: some View {
        VStack(alignment: .leading, spacing: Spacing.small) {
            Text("From \(session)")
                .font(Typography.plateLabel)
                .foregroundStyle(Palette.secondaryText.color)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("question-session")
            if let excerpt {
                Text(verbatim: excerpt)
                    .font(Typography.note)
                    .foregroundStyle(Palette.secondaryText.color)
                    .lineLimit(Self.contextLines)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(Spacing.medium)
                    .background(
                        Color(uiColor: .secondarySystemGroupedBackground),
                        in: RoundedRectangle(cornerRadius: Radius.medium, style: .continuous)
                    )
                    .accessibilityIdentifier("question-context")
            }
        }
    }
}
