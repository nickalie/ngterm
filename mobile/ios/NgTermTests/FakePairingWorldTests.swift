import NgtermCore
import NgtermCoreFakes
import NgtermFeatures
import Testing

@testable import NgTerm

/// The fake world's machine to pair with, which the pairing's UI test relies on: its code, its host key's question, its
/// digits, and its session once they are confirmed.
@MainActor
@Suite("the fake world's machine to pair with")
internal struct FakePairingWorldTests {
    @Test("the clipboard's code pairs once the key is trusted and the digits are confirmed")
    internal func pairs() async throws {
        let cues = HeldCues()
        let graph = FakeWorld.graph(
            arguments: [CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakePairingArgument]
        ) { await cues.next($0) }
        #expect(await !graph.pairing.camera.allow())
        let code = try #require(graph.clipboard.text())
        #expect(graph.pairing.readCode("https://example.com") == nil)
        let offer = try #require(graph.pairing.readCode(code))
        let id = graph.pairing.makeMachineId()
        let request = PairingRequest(machineId: id, code: code, keyId: "fake-key", deviceName: "iPhone", machines: [])
        let connections = graph.connections
        let pairing = Task {
            try await connections.pair(request)
        }
        try await AppWindow.until("the host key's question") {
            connections.links[id] == .hostKeyUnknown(fingerprint: FakePairingWorld.hostKey)
        }
        connections.answerHostKey(machineId: id, fingerprint: FakePairingWorld.hostKey, trust: true)
        try await AppWindow.until("the digits") {
            connections.pairings[id] == .confirming(digits: FakePairingWorld.digits)
        }
        try await AppWindow.until("the wait for the confirmation") { cues.asked == [.pairingConfirmed] }
        cues.letOn()
        guard case .paired(let machine) = try await pairing.value else {
            Issue.record("not paired")
            return
        }
        #expect(machine.host == offer.host)
        await connections.connect(machine).value
        try await AppWindow.until("its session") { connections.trees[id]?.map(\.name) == ["api"] }
    }
}
