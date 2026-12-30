import NgtermCore
import NgtermCoreFakes
import NgtermFeatures
import SwiftUI
import Testing
import UIKit

@testable import NgTerm

/// The sheet of a held question opened from a list, over a window of the app's scene on the fake world's `desk`.
///
/// A swipe answers nothing and keeps what was typed, and the sheet goes once the machine took an answer. Return and
/// the buttons are the UI tests' (`QuestionTests`): SwiftUI's field takes no Return from code.
@MainActor
@Suite("the sheet of a question opened from a list")
internal struct QuestionPromptTests {
    // the window the question shows over, and what is behind it
    private struct Asked {
        let model: MachinesModel
        let core: FakeMobileCore
        let window: UIWindow
        let host: UIViewController

        // the answers the machine got
        var answers: [FakeCall] {
            core.calls.filter { $0.method == "answerQuestion" }
        }
    }

    // the question of `docs-site`, opened from the list
    private static func ask() async throws -> Asked {
        let graph = FakeWorld.graph(
            arguments: [CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakeQuestionArgument]
        )
        let model = MachinesModel(graph: graph)
        graph.start()
        try await AppWindow.until("the waiting session") { !model.waiting.isEmpty }
        let core = try #require(graph.connections.core as? FakeMobileCore)
        let view = Color.clear.questionPrompt(model.questions) { _ in
            // no test here opens the session
        }
        let (window, host) = try AppWindow.show(view)
        try open(model)
        return Asked(model: model, core: core, window: window, host: host)
    }

    // opens the first waiting session's question, as its row in the list does
    private static func open(_ model: MachinesModel) throws {
        let waiting = try #require(model.waiting.first)
        model.questions.show(machineId: waiting.machineId, session: waiting.session)
    }

    @Test("a swipe answers nothing, and the question opened again has what was typed")
    internal func swiped() async throws {
        let asked = try await Self.ask()
        defer { asked.window.isHidden = true }
        let sheet = try await AppWindow.sheet(over: asked.host)
        #expect(AppWindow.titles(in: sheet.view).contains("Question"))
        AppWindow.enter("staging", in: try await AppWindow.field(in: sheet.view))
        try await AppWindow.until("the draft") { asked.model.questions.open?.draft.text == "staging" }

        try AppWindow.swipeAway(asked.host)
        try await AppWindow.until("the question closes") { asked.model.questions.open == nil }
        try await AppWindow.until("the sheet goes") { asked.host.presentedViewController == nil }
        #expect(asked.answers.isEmpty)
        #expect(asked.model.waiting.map(\.session.id) == ["docs-site"], "it still waits for the user")

        try Self.open(asked.model)
        let again = try await AppWindow.sheet(over: asked.host)
        #expect(try await AppWindow.field(in: again.view).text == "staging")
    }

    @Test("the answer has what was typed; the sheet stays without a reply, and goes once the answer is taken")
    internal func answered() async throws {
        let asked = try await Self.ask()
        defer { asked.window.isHidden = true }
        let sheet = try await AppWindow.sheet(over: asked.host)
        AppWindow.enter("staging", in: try await AppWindow.field(in: sheet.view))
        try await AppWindow.until("the draft") { asked.model.questions.open?.draft.text == "staging" }
        let open = try #require(asked.model.questions.open)
        let reply = open.draft.reply(to: open.held.ask, button: "deploy")
        #expect(reply == AskReply(button: "deploy", text: "staging", selected: nil))

        asked.model.questions.answer(reply)
        try await AppWindow.until("no reply") { asked.model.questions.open?.answering == .unsent(reason: nil) }
        #expect(AppWindow.showsSheet(asked.host), "it can be answered again")

        asked.model.questions.answer(reply)
        try await AppWindow.until("the sheet goes") { asked.host.presentedViewController == nil }
        let answer = FakeCall("answerQuestion", [FakeQuestionWorld.machineId, "P1", "stage", reply])
        #expect(asked.answers == [answer, answer])
        #expect(asked.model.questions.open == nil)
    }
}
