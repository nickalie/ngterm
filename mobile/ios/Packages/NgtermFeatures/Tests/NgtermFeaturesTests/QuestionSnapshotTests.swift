import Foundation
import NgtermCore
import NgtermDesign
import SwiftUI
import Testing

@testable import NgtermFeatures

/// Goldens of a held question's sheet: waiting, its answer on its way or not taken, and over.
@MainActor
@Suite("question sheet snapshots")
internal struct QuestionSnapshotTests {
    private static let now = Date(timeIntervalSince1970: 1_000_000)
    private static let context = """
        Ran the tests: 214 passed.
        The deploy script needs a stage. The last deploy to production was two days ago, from main.
        """

    private static func question(_ answering: Answering, seconds: Int64?) -> ShownQuestion {
        var ask = TestAsks.choosing(TestAsks.choices(multiple: false, checked: ["a"], other: "Another stage"))
        ask.title = "Where should it go?"
        ask.buttons = [
            RemoteAskButton(id: "yes", label: "Deploy", hotkey: nil),
            RemoteAskButton(id: "no", label: "Not now", hotkey: nil),
        ]
        let held = HeldQuestion(
            ask: ask,
            paneId: "P1",
            expiresMs: seconds.map { now.epochMilliseconds + $0 * 1_000 },
            context: context
        )
        let key = SessionKey(machineId: "m1", sessionId: "s1")
        var question = ShownQuestion(key: key, sessionName: "docs-site", held: held)
        question.answering = answering
        return question
    }

    private static func page(_ question: ShownQuestion) -> some View {
        QuestionPage(question: question, now: now, draft: .constant(question.draft), onAnswer: ignore) {
            // a golden opens nothing
        }
        .environment(\.standsStill, true)
    }

    private static func ignore(_: AskReply) {
        // a golden answers nothing
    }

    @Test("a question from a list, with the text around it and the time left", arguments: ScreenVariant.allCases)
    internal func waiting(variant: ScreenVariant) {
        ScreenSnapshot.check(Self.page(Self.question(.open, seconds: 200)), named: "question", variant: variant)
    }

    @Test("an answer that wasn't taken", arguments: [ScreenVariant.light, .dark])
    internal func unsent(variant: ScreenVariant) {
        let question = Self.question(.unsent(reason: "no space left on the device"), seconds: 40)
        ScreenSnapshot.check(Self.page(question), named: "question-unsent", variant: variant)
    }

    @Test("a question that is over", arguments: ScreenVariant.allCases)
    internal func over(variant: ScreenVariant) {
        ScreenSnapshot.check(Self.page(Self.question(.open, seconds: 0)), named: "question-over", variant: variant)
    }

    @Test("a question that ended after an answer with no reply")
    internal func unconfirmed() {
        var question = Self.question(.over, seconds: nil)
        question.isUnconfirmed = true
        ScreenSnapshot.check(Self.page(question), named: "question-unconfirmed", variant: .light)
    }
}
