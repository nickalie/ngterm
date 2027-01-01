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
    private static let typed = AskDraft(TestAsks.plain()).withText("after lunch")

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
        let questions = window()
        questions.show(machineId: "m1", session: session)
        return questions
    }

    private func window() -> Questions {
        Questions(connections: test.connections, answers: test.graph.answers)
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
        questions.keep(Self.typed, of: "A1")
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
        questions.show(machineId: "m1", session: TestQuestions.plain(expiresMs: nil))
        #expect(questions.open?.answering == .accepted, "opened again before the next listing")
        #expect(questions.open?.draft == AskDraft(TestAsks.plain()), "a taken answer is no draft any more")
        #expect(questions.answer(Self.yes) == nil)
    }

    @Test("an answer that wasn't taken says why, keeps what was typed, and goes again")
    internal func sentAgain() async throws {
        defer { test.remove() }
        let questions = try await open()
        questions.keep(Self.typed, of: "A1")
        test.core.questionOutcomes = [.unanswered, .failed(reason: "the disk is full")]
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .unsent(reason: nil))
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .unsent(reason: "the disk is full"))
        test.core.failNext("answerQuestion", with: .Remote(reason: "no answer"))
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .unsent(reason: "No answer."))
        #expect(questions.open?.draft == Self.typed)
        await questions.answer(Self.yes)?.value
        #expect(questions.open == nil)
    }

    @Test("a question the machine no longer has is over, and says when an earlier answer may have been taken")
    internal func ended() async throws {
        defer { test.remove() }
        let questions = try await open()
        test.core.questionOutcomes = [.ended]
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .over)
        #expect(questions.open?.isUnconfirmed == false)
        #expect(questions.answer(Self.yes) == nil)
    }

    @Test("a question that ends says when an earlier answer got no reply, and not after one that was refused")
    internal func unconfirmed() async throws {
        defer { test.remove() }
        let questions = try await open()
        test.core.questionOutcomes = [.failed(reason: "the disk is full"), .unanswered, .ended]
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.isUnconfirmed == false)
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.isUnconfirmed == true)
        await questions.answer(Self.yes)?.value
        #expect(questions.open?.answering == .over)
        #expect(questions.open?.isUnconfirmed == true)
    }

    @Test("a question opened again, also in another window, has what was typed and waits for the answer on its way")
    internal func openedAgain() async throws {
        defer { test.remove() }
        let questions = try await open()
        questions.keep(Self.typed, of: "A1")
        test.core.questionOutcomes = [.failed(reason: "the disk is full")]
        let gate = test.core.hold("answerQuestion")
        let sending = questions.answer(Self.yes)
        await gate.reached()
        questions.close()
        let other = window()
        for window in [questions, other] {
            window.show(machineId: "m1", session: TestQuestions.plain(expiresMs: nil))
            #expect(window.open?.answering == .sending)
            #expect(window.open?.draft == Self.typed)
            #expect(window.answer(Self.yes) == nil, "one answer at a time")
        }
        gate.open()
        await sending?.value
        #expect(questions.open?.answering == .unsent(reason: "the disk is full"))
        #expect(other.open?.answering == .unsent(reason: "the disk is full"))
        #expect(questions.open?.draft == Self.typed, "what goes again is what the user typed")
        #expect(other.open?.draft == Self.typed)
        #expect(answers.count == 1)
    }

    @Test("a question that is over says what became of it")
    internal func overWords() async throws {
        defer { test.remove() }
        let questions = try await open()
        var question = try #require(questions.open)
        question.answering = .accepted
        #expect(QuestionOverPage.words(of: question) == "The machine took your answer.")
        question.answering = .over
        #expect(QuestionOverPage.words(of: question).contains("answered in the terminal"))
        question.isUnconfirmed = true
        #expect(QuestionOverPage.words(of: question).contains("didn't confirm your answer"))
    }

    @Test("a question answered elsewhere is over, while a machine out of reach says nothing about it")
    internal func answeredElsewhere() async throws {
        defer { test.remove() }
        let questions = try await open()
        test.connections.disconnect(machineId: "m1")
        #expect(questions.open?.answering == .open)
        await test.connections.connect(TestGraph.machine(keyId: "k1").core).value
        await list([fakeSession(id: "s1", name: "docs-site")])
        #expect(questions.open?.answering == .over)
        #expect(questions.answer(Self.yes) == nil)
        #expect(answers.isEmpty)
    }

    @Test("no answer goes once the question's time is up")
    internal func expired() async throws {
        defer { test.remove() }
        let questions = try await open(expiresMs: test.clock.now.epochMilliseconds + 1_000)
        test.clock.now += 1
        #expect(questions.answer(Self.yes) == nil)
        #expect(questions.open?.answering == .over)
        #expect(answers.isEmpty)
    }

    @Test("closing answers nothing and keeps what was typed, and a session with no question opens none")
    internal func closed() async throws {
        defer { test.remove() }
        let questions = try await open()
        questions.keep(Self.typed, of: "A1")
        questions.close()
        #expect(questions.open == nil)
        #expect(answers.isEmpty)
        questions.show(machineId: "m1", session: TestQuestions.plain(expiresMs: nil))
        #expect(questions.open?.draft == Self.typed)
        questions.close()
        questions.show(machineId: "m1", session: fakeSession(id: "s2"))
        #expect(questions.open == nil)
    }

    @Test("why an answer wasn't taken reads as a sentence of its own")
    internal func unsentWords() {
        let words = QuestionStanding.words(unsent: "the disk is full")
        #expect(words == "Your answer wasn't taken. The disk is full. Try again.")
    }

    @Test("the time left reads in minutes, then in seconds")
    internal func timeLeft() {
        #expect(QuestionStanding.words(61) == "Goes back to the terminal in 2 min")
        #expect(QuestionStanding.words(60) == "Goes back to the terminal in 60 s")
    }
}
