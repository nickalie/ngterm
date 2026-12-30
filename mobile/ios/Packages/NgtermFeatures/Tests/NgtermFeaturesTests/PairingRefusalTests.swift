import NgtermCoreFakes
import Testing

@testable import NgtermFeatures

/// What the pairing page says about a text that starts no pairing: the core's note for a code of agterm, which the
/// linked core knows, and the app's own words for any other text.
@MainActor
@Suite("a text that starts no pairing")
internal struct PairingRefusalTests {
    private let test = TestGraph()

    // a page ready to take a code
    private func ready() async throws -> PairingModel {
        _ = try await test.seedKey()
        return PairingModel(graph: test.graph)
    }

    @Test("a scanned code of agterm gets the core's note, the same for each read of it, and the next code pairs")
    internal func scannedAgtermCode() async throws {
        defer { test.remove() }
        let model = try await ready()
        await model.scan()
        model.take(TestPairing.agtermCode(host: "studio.lan"))
        let said = PairingStage.code(refusal: PairingRefusal(note: TestPairing.agtermNote, number: 1))
        #expect(model.stage == said)
        #expect(model.camera == .scanning)
        model.take(TestPairing.agtermCode(host: "studio.lan"))
        #expect(model.stage == said, "VoiceOver says a refusal that changes, so not this one")
        model.take(TestPairing.agtermCode(host: "laptop.lan"))
        #expect(model.stage == .code(refusal: PairingRefusal(note: TestPairing.agtermNote, number: 2)))
        #expect(!test.core.calls.contains { $0.method == "pair" })
        model.take(TestPairing.code)
        #expect(model.isPairing)
        #expect(model.camera == .off)
        await Wait.until { !model.isPairing }
    }

    @Test("a pasted code of agterm gets the core's note, another text doesn't, and the next code pairs")
    internal func pastedAgtermCode() async throws {
        defer { test.remove() }
        let model = try await ready()
        test.clipboard.held = " \(TestPairing.agtermCode(host: "studio.lan"))\n"
        model.paste()
        #expect(model.stage == .code(refusal: PairingRefusal(note: TestPairing.agtermNote, number: 1)))
        test.clipboard.held = "https://example.com"
        model.paste()
        #expect(model.stage == .code(refusal: .notACode))
        #expect(!test.core.calls.contains { $0.method == "pair" })
        test.clipboard.held = TestPairing.code
        model.paste()
        #expect(model.isPairing)
        await Wait.until { !model.isPairing }
    }

    @Test("the page says the core's note for a code of agterm, and its own words for any other text")
    internal func refusalWords() {
        defer { test.remove() }
        #expect(PairingRefusal(note: TestPairing.agtermNote, number: 1).message == TestPairing.agtermNote)
        #expect(
            PairingRefusal.notACode.message
                == "That is not an ngterm pairing code. Use the code from Add Phone on the machine."
        )
    }
}
