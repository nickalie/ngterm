import NgtermCore
import NgtermCoreFakes
import Testing

/// The fake core's pairings, held questions and phone settings.
@Suite("the fake core's pairings and questions", .timeLimit(.minutes(1)))
internal struct FakeMobileCorePhonesTests {
    private static let machine = Machine(id: "m1", label: "box", host: "box.example", port: 22, user: "me", keyId: "k1")
    private static let request = PairingRequest(
        machineId: "m1",
        code: "a code",
        keyId: "k1",
        deviceName: "phone",
        machines: []
    )
    private static let yes = AskReply(button: "yes", text: nil, selected: nil)

    private static func asking(_ questionId: String) -> RemoteSession {
        var session = fakeSession(id: "s1")
        let ask = RemoteAsk(
            id: questionId,
            title: "Run the tests?",
            message: nil,
            buttons: [RemoteAskButton(id: "yes", label: "Yes", hotkey: nil)],
            defaultId: nil,
            destructiveId: nil,
            cancelId: nil,
            style: "terminal",
            align: "left",
            width: nil,
            pane: nil,
            input: nil,
            choices: nil
        )
        session.question = HeldQuestion(ask: ask, paneId: "P1", expiresMs: nil, context: nil)
        return session
    }

    @Test("a pairing reports its steps and ends as the test says")
    internal func pairingReportsItsSteps() async throws {
        let core = FakeMobileCore()
        #expect(try await core.pair(request: Self.request) == .notACode)
        core.pairingSteps["m1"] = [.connecting, .confirming(digits: "123456")]
        core.pairingOutcomes["m1"] = .paired(machine: Self.machine)
        #expect(try await core.pair(request: Self.request) == .paired(machine: Self.machine))
        #expect(
            core.emitted == [
                .pairing(machineId: "m1", step: .connecting),
                .pairing(machineId: "m1", step: .confirming(digits: "123456")),
            ]
        )
    }

    @Test("a cancelled pairing ends as cancelled, and the next one goes on")
    internal func cancelledPairing() async throws {
        let core = FakeMobileCore()
        core.pairingOutcomes["m1"] = .paired(machine: Self.machine)
        let gate = core.hold("pair")
        let pairing = Task {
            try await core.pair(request: Self.request)
        }
        await gate.reached()
        try core.cancelPairing(machineId: "m1")
        gate.open()
        await #expect(throws: MobileError.Cancelled) {
            try await pairing.value
        }
        #expect(try await core.pair(request: Self.request) == .paired(machine: Self.machine))
    }

    @Test("a held question takes one answer")
    internal func questionTakesOneAnswer() async throws {
        let core = FakeMobileCore()
        await #expect(throws: MobileError.NotConnected(machineId: "m1")) {
            try await core.answerQuestion(machineId: "m1", paneId: "P1", questionId: "q1", answer: Self.yes)
        }
        try await core.connect(machine: Self.machine)
        core.sessions["m1"] = [Self.asking("q1")]
        for (pane, expected) in [("P2", QuestionOutcome.ended), ("P1", .accepted), ("P1", .ended)] {
            let outcome = try await core.answerQuestion(
                machineId: "m1",
                paneId: pane,
                questionId: "q1",
                answer: Self.yes
            )
            #expect(outcome == expected)
        }
        #expect(core.emitted.contains(.tree(machineId: "m1", sessions: [fakeSession(id: "s1")], hint: nil)))
        core.questionOutcomes = [.unanswered]
        let queued = try await core.answerQuestion(machineId: "m1", paneId: "P1", questionId: "q1", answer: Self.yes)
        #expect(queued == .unanswered)
    }

    @Test("the phone's settings are recorded")
    internal func settingsAreRecorded() throws {
        let core = FakeMobileCore()
        try core.followWindows(true)
        try core.setDevice(.iphone)
        try core.useHostLook(true)
        try core.showImages(true)
        #expect(
            core.calls == [
                FakeCall("followWindows", [true]),
                FakeCall("setDevice", [PhoneDevice.iphone]),
                FakeCall("useHostLook", [true]),
                FakeCall("showImages", [true]),
            ]
        )
    }
}
