import Foundation
import NgtermCore
import NgtermDesign
import SwiftUI

/// A held question at `now`: its form while it waits, or that it is over (mobile/android's `QuestionContent`).
internal struct QuestionPage: View {
    private static let millisecondsPerSecond = 1_000.0

    internal let question: ShownQuestion
    internal let now: Date
    @Binding internal var draft: AskDraft
    internal let onAnswer: @MainActor (AskReply) -> Void
    internal let onOpenSession: @MainActor () -> Void

    internal var body: some View {
        if case .over(let isUnconfirmed) = standing {
            QuestionOverPage(
                title: question.held.ask.title,
                isUnconfirmed: isUnconfirmed,
                onOpenSession: onOpenSession
            )
        } else {
            AskQuestion(
                ask: question.held.ask,
                draft: $draft,
                surroundings: QuestionSurroundings(
                    session: question.sessionName,
                    context: question.held.context,
                    answering: standing,
                    secondsLeft: secondsLeft,
                    onOpenSession: onOpenSession
                ),
                onAnswer: onAnswer
            )
        }
    }

    // the whole seconds until the question's time is up; none for one that waits as long as it takes
    private var secondsLeft: Int? {
        question.held.expiresMs.map { expires in
            let left = Double(expires - now.epochMilliseconds) / Self.millisecondsPerSecond
            return max(0, Int(left.rounded(.up)))
        }
    }

    // a question whose time is up is over, unless its answer is on its way
    private var standing: Answering {
        guard secondsLeft == 0, question.answering.takesAnswer else {
            return question.answering
        }
        return .over(isUnconfirmed: question.answering != .open)
    }
}
