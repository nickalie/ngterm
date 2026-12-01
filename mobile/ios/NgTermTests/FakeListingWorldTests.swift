import NgtermCore
import NgtermCoreFakes
import NgtermFeatures
import Testing

@testable import NgTerm

/// The fake world's held listings, which the UI tests of the New session menu rely on: when the launch asks, every
/// listing of sessions waits for the cue `listingLands`, and each one after it goes through at once.
@MainActor
@Suite("the fake world's held listings")
internal struct FakeListingWorldTests {
    private let work = AppWindow.work

    private let cues = HeldCues()

    // a listing of `machineId` on `core`, running; its outcome is nil until it lands
    private func listing(_ core: FakeMobileCore, of machineId: String) -> Outcome<[RemoteSession]> {
        let outcome = Outcome<[RemoteSession]>()
        Task {
            do {
                outcome.result = .success(try await core.listSessions(machineId: machineId))
            } catch {
                outcome.result = .failure(error)
            }
        }
        return outcome
    }

    @Test("each listing waits at its own gate until the landing, and none waits after it")
    internal func gates() async throws {
        let core = FakeMobileCore()
        let held = HeldListings(core: core)
        let first = held.latest
        let one = listing(core, of: work.machineId)
        await first.reached()
        held.holdNext()
        let second = held.latest
        let two = listing(core, of: work.machineId)
        await second.reached()
        #expect(second !== first, "the second listing waits at the first's gate")
        #expect(one.result == nil && two.result == nil, "a listing landed before the landing")

        held.land()
        try await AppWindow.until("the held listings did not land") { one.result != nil && two.result != nil }
        #expect(held.hasLanded)
        held.holdNext()
        #expect(held.latest === second, "a listing after the landing is held")
        let three = listing(core, of: work.machineId)
        try await AppWindow.until("a listing after the landing waited") { three.result != nil }
    }

    @Test("asked by the launch, the world's listings land on the cue, with the world's sessions")
    internal func onTheCue() async throws {
        let graph = FakeWorld.graph(
            arguments: [
                CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakeSessionArgument,
                CoreChoice.fakeListingHeldArgument,
            ]
        ) { [cues] cue in
            await cues.next(cue)
        }
        let core = try #require(graph.connections.core as? FakeMobileCore)
        graph.start()
        try await AppWindow.until { graph.connections.links[work.machineId] == .connected }
        try await AppWindow.until { cues.asked == [.listingLands] }
        let before = core.calls.count { $0.method == "listSessions" }
        let held = listing(core, of: work.machineId)
        try await AppWindow.until { core.calls.count { $0.method == "listSessions" } > before }
        #expect(held.result == nil, "a listing landed before the cue")

        cues.letOn()
        try await AppWindow.until("the held listing did not land") { held.result != nil }
        let sessions = try #require(held.result).get()
        #expect(sessions.contains { $0.id == work.sessionId })
        let after = listing(core, of: work.machineId)
        try await AppWindow.until("a listing after the cue waited") { after.result != nil }
    }
}
