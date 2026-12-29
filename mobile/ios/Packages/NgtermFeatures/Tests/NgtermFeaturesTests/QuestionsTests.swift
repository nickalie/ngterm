import Foundation
import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgtermFeatures

/// A held question answered from a list, as mobile/android's `QuestionsTest` has it.
@MainActor
@Suite("the held questions", .timeLimit(.minutes(1)))
internal struct QuestionsTests {
    private static let yes = AskReply(button: "yes", text: nil, selected: nil)

    private let test = TestGraph()

    private var answers: [FakeCall] {
        test.core.calls.filter { $0.method == "answerQuestion" }
    }

    // m1 connected and listing docs-site, whose question is open
    private func open(expiresMs: Int64? = nil) async throws -> Questions {
        let session = TestQuestions.plain(expiresMs: expiresMs)
        try test.seed(TestGraph.machine(keyId: "k1"))
        test.core.sessions["m1"] = [session]
        await test.connections.connect(TestGraph.machine(keyId: "k1").core).value
        await test.settled()
        let questions = Questions(connections: test.connections)
        questions.show(machineId: "m1", session: session)
        return questions
    }

    private func list(_ sessions: [RemoteSession]) async {
        test.core.sessions["m1"] = sessions
        await test.connections.listSessions(machineId: "m1")
        await test.settled()
    }

    @Test("an answer goes to the pane that asked, and the taken question closes")
    internal func accepted() async throws {
        defer { test.remove() }
        let questions = try await open()
        #expect(questions.open?.sessionName == "docs-site")
        #expect(questions.open?.answering == .open)
        let gate = test.core.hold("answerQuestion")
        let sending = questions.answer(Self.yes)
        await gate.reached()
        #expect(questions.open?.answering == .sending)
        #expect(questions.answer(Self.yes) == nil, "one answer at a time")
        gate.open()
        await sending?.value
        #expect(questions.open == nil)
        #expect(answers == [FakeCall("answerQuestion", ["m1", "P1", "A1", Self.yes])])
    }

    @Test("an answer that wasn't taken says why, keeps what was typed, and goes again")
    internal func sentAgain() async throws {
        defer { test.remove() }
        let questions = try await open()
        let typed = AskDraft(TestAsks.asking(RemoteAskInput(multiline: false, value: "later", placeholder: nil)))
        questions.keep(typed, of: "A1")
        test.core.questionOutcomes = [.unanswered, .failed(reason: "the disk is full")]
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .unsent(reason: nil))
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .unsent(reason: "the disk is full"))
        test.core.failNext("answerQuestion", with: .Remote(reason: "no answer"))
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .unsent(reason: "no answer"))
        #expect(questions.open?.draft == typed)
        await questions.answer(Self.yes)?.value
        #expect(questions.open == nil)
    }

    @Test("a question the machine no longer has is over, and says when an earlier answer may have been taken")
    internal func ended() async throws {
        defer { test.remove() }
        let questions = try await open()
        test.core.questionOutcomes = [.ended]
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .over(isUnconfirmed: false))
        #expect(questions.answer(Self.yes) == nil)

        questions.show(machineId: "m1", session: TestQuestions.plain(expiresMs: nil))
        test.core.questionOutcomes = [.unanswered, .ended]
        await questions.answer(Self.yes)?.value
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .over(isUnconfirmed: true))
    }

    @Test("a question answered elsewhere is over, while a machine out of reach says nothing about it")
    internal func answeredElsewhere() async throws {
        defer { test.remove() }
        let questions = try await open()
        test.connections.disconnect(machineId: "m1")
        #expect(questions.open?.answering == .open)
        await test.connections.connect(TestGraph.machine(keyId: "k1").core).value
        await list([fakeSession(id: "s1", name: "docs-site")])
        #expect(questions.open?.answering == .over(isUnconfirmed: false))
        #expect(questions.answer(Self.yes) == nil)
        #expect(answers.isEmpty)
    }

    @Test("no answer goes once the question's time is up")
    internal func expired() async throws {
        defer { test.remove() }
        let questions = try await open(expiresMs: test.clock.now.epochMilliseconds + 1_000)
        test.clock.now += 1
        #expect(questions.answer(Self.yes) == nil)
        #expect(questions.open?.answering == .over(isUnconfirmed: false))
        #expect(answers.isEmpty)
    }

    @Test("closing answers nothing, and a session with no question opens none")
    internal func closed() async throws {
        defer { test.remove() }
        let questions = try await open()
        questions.close()
        #expect(questions.open == nil)
        #expect(answers.isEmpty)
        questions.show(machineId: "m1", session: fakeSession(id: "s2"))
        #expect(questions.open == nil)
    }

    @Test("the time left reads in minutes, then in seconds")
    internal func timeLeft() {
        #expect(QuestionStanding.words(61) == "Goes back to the terminal in 2 min")
        #expect(QuestionStanding.words(60) == "Goes back to the terminal in 60 s")
    }
}
