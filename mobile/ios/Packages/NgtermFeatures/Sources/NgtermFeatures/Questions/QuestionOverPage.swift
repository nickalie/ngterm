import NgtermCore
import NgtermDesign
import SwiftUI

/// A held question that no longer waits here: its title, one sentence on what became of it, and Open session.
internal struct QuestionOverPage: View {
    internal let question: ShownQuestion
    internal let onOpenSession: @MainActor () -> Void

    internal var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Spacing.large) {
                Text(verbatim: question.held.ask.title)
                    .font(.title2.bold())
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isHeader)
                Text(words)
                    .foregroundStyle(Palette.secondaryText.color)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("question-over")
                WideButton(String(localized: "Open session"), action: onOpenSession)
                    .accessibilityIdentifier("question-open-session")
            }
            .frame(maxWidth: OnboardingLayout.width, alignment: .leading)
            .padding(.horizontal, Spacing.xLarge)
            .padding(.vertical, Spacing.large)
            .frame(maxWidth: .infinity)
        }
        .background(Color(uiColor: .systemGroupedBackground))
        .onAppear {
            AccessibilityNotification.Announcement(words).post()
        }
    }

    private var words: String {
        Self.words(of: question)
    }

    /// What became of `question`.
    nonisolated internal static func words(of question: ShownQuestion) -> String {
        guard question.answering != .accepted else {
            return String(localized: "The machine took your answer.")
        }
        return question.isUnconfirmed
            ? String(
                localized: """
                    This question no longer waits. The machine didn't confirm your answer, so open the session to see \
                    if it was taken.
                    """
            )
            : String(
                localized: """
                    This question no longer waits here. It was answered in the terminal, it went back there, or its \
                    time ran out.
                    """
            )
    }
}
