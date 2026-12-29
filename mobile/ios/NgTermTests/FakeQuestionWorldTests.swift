import NgtermCore
import NgtermCoreFakes
import NgtermFeatures
import Testing

@testable import NgTerm

/// The fake world's held question, which the UI test of a question from a list relies on.
@MainActor
@Suite("the fake world's held question")
internal struct FakeQuestionWorldTests {
    @Test("the session waits with its question until the second answer is taken")
    internal func answered() async throws {
        let graph = FakeWorld.graph(
            arguments: [CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakeQuestionArgument]
        )
        let model = MachinesModel(graph: graph)
        graph.start()
        try await AppWindow.until("the waiting session") { model.waiting.map(\.session.id) == ["docs-site"] }
        let waiting = try #require(model.waiting.first)
        model.questions.show(machineId: waiting.machineId, session: waiting.session)
        #expect(model.questions.open?.held.ask.title == FakeQuestionWorld.title)
        let reply = AskReply(button: "deploy", text: "staging", selected: nil)
        await model.questions.answer(reply)?.value
        #expect(model.questions.open?.answering == .unsent(reason: nil))
        await model.questions.answer(reply)?.value
        #expect(model.questions.open == nil)
        try await AppWindow.until("the list without it") { model.waiting.isEmpty }
    }
}
