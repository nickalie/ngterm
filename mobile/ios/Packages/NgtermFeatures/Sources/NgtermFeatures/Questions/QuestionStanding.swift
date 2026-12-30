import Foundation
import NgtermCore
import NgtermDesign
import SwiftUI

/// One line over a held question's buttons: the time until it goes back to its terminal, that an answer is on its way,
/// or why the last one wasn't taken.
internal struct QuestionStanding: View {
    nonisolated private static let minute = 60

    internal let answering: Answering
    // the whole seconds until the question's time is up; `nil` when it waits as long as it takes
    internal let secondsLeft: Int?

    internal var body: some View {
        switch answering {
        case .sending:
            UnderWayLabel(String(localized: "Sending your answer"))
                .accessibilityIdentifier("question-sending")

        case .unsent(let reason):
            InlineProblem(Self.words(unsent: reason))
                .accessibilityIdentifier("question-unsent")
                .onAppear {
                    AccessibilityNotification.Announcement(Self.words(unsent: reason)).post()
                }

        case .accepted, .open, .over:
            if let secondsLeft {
                Text(Self.words(secondsLeft))
                    .font(Typography.note)
                    .foregroundStyle(Palette.secondaryText.color)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("question-time-left")
            }
        }
    }

    /// Why the last answer wasn't taken, for the machine's `reason` if it gave one.
    nonisolated internal static func words(unsent reason: String?) -> String {
        reason.map { String(localized: "Your answer wasn't taken. \(Sentence.of($0)) Try again.") }
            ?? String(localized: "The machine didn't answer. Check the connection and try again.")
    }

    /// The time left of a question with `seconds` to go, in minutes while there are more than one.
    nonisolated internal static func words(_ seconds: Int) -> String {
        guard seconds > minute else {
            return String(localized: "Goes back to the terminal in \(seconds) s")
        }
        return String(localized: "Goes back to the terminal in \((seconds + minute - 1) / minute) min")
    }
}
