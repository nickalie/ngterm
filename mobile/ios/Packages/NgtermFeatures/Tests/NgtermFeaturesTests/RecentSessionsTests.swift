import Foundation
import NgtermCore
import NgtermCoreFakes
import NgtermDesign
import Observation
import Testing

@testable import NgtermFeatures

/// A machine's list of recent sessions, and what its rows say of the work and the questions.
@MainActor
@Suite("the recent sessions", .timeLimit(.minutes(1)))
internal struct RecentSessionsTests {
    private let test = TestGraph()

    // m1 connected and listing `sessions`
    private func model(_ sessions: [RemoteSession]) async throws -> SessionsModel {
        try test.seed(TestGraph.machine(keyId: "k1"))
        test.core.sessions["m1"] = sessions
        await test.connections.connect(TestGraph.machine(keyId: "k1").core).value
        await test.settled()
        return SessionsModel(graph: test.graph, machineId: "m1", windows: SessionWindows())
    }

    private func changed(_ id: String, minutesAgo: Double) -> RemoteSession {
        var session = fakeSession(id: id)
        session.statusSinceMs = test.clock.now.addingTimeInterval(-minutesAgo * 60).epochMilliseconds
        return session
    }

    private func shown(_ model: SessionsModel) throws -> [String] {
        let state = try #require(model.state)
        guard case .sessions(let attached, let topLevel, let others, _) = SessionsBody(state) else {
            return []
        }
        return (attached + topLevel + others).map(\.id)
    }

    // what the panel over the list says of the recent choice, if it does
    private func noneLeft(_ model: SessionsModel) throws -> NoneRecent? {
        let listing = SessionsListing(SessionsBody(try #require(model.state)), isCreating: false)
        guard case .noneRecent(let none, _) = listing?.panel else {
            return nil
        }
        return none
    }

    @Test("the choice keeps the sessions that changed lately, are busy or wait, and drops them as time passes")
    internal func recent() async throws {
        defer { test.remove() }
        var busy = fakeSession(id: "busy")
        busy.status = "active"
        let model = try await model([busy, changed("new", minutesAgo: 3), changed("old", minutesAgo: 20)])
        #expect(try shown(model) == ["busy", "new", "old"])
        model.recent = .fiveMinutes
        #expect(try shown(model) == ["busy", "new"])
        model.recent = .hour
        #expect(try shown(model) == ["busy", "new", "old"])
        model.recent = .fifteenMinutes
        test.clock.now += 13 * 60
        model.checkRecent()
        #expect(try shown(model) == ["busy"])
    }

    @Test("a look at the list again makes it anew")
    internal func checked() async throws {
        defer { test.remove() }
        let model = try await model([changed("new", minutesAgo: 3)])
        model.recent = .fiveMinutes
        let isTold = FetchCount()
        withObservationTracking {
            _ = model.state
        } onChange: {
            MainActor.assumeIsolated {
                isTold.count += 1
            }
        }
        model.checkRecent()
        #expect(isTold.count == 1)
    }

    @Test("one choice serves every machine's list")
    internal func shared() async throws {
        defer { test.remove() }
        let model = try await model([fakeSession(id: "s1")])
        model.recent = .hour
        #expect(SessionsModel(graph: test.graph, machineId: "m2", windows: SessionWindows()).recent == .hour)
    }

    @Test("with none left the body says so, and a search says that it covered only the recent ones")
    internal func noneRecent() async throws {
        defer { test.remove() }
        let model = try await model([changed("old", minutesAgo: 20)])
        model.recent = .fiveMinutes
        let none = try #require(try noneLeft(model))
        #expect(none.title == "Nothing recent")
        #expect(none.message == "No session is busy, waits for you or changed in this time: Last 5 minutes.")
        model.query = " old "
        let missed = try #require(try noneLeft(model))
        #expect(missed.title == "No recent session matches “old”")
        let covers = "The search covers only the sessions that are"
        #expect(missed.message == "\(covers) busy, wait for you or changed in this time: Last 5 minutes.")
        model.recent = .all
        #expect(try shown(model) == ["old"], "the search goes on over every session")
        model.query = "zzz"
        #expect(model.state.map(SessionsBody.init) == .noMatch(query: "zzz", failure: nil))
    }

    @Test("a machine that gives no change times is said to give none, with a search or without")
    internal func untimed() async throws {
        defer { test.remove() }
        var idle = fakeSession(id: "api")
        idle.statusTimed = false
        let model = try await model([idle])
        model.recent = .hour
        let none = try #require(try noneLeft(model))
        let untold = "This machine doesn't say when its sessions changed."
        #expect(none.message == "No session is busy or waits for you. \(untold)")
        model.query = "api"
        let missed = try #require(try noneLeft(model))
        #expect(missed.title == "No recent session matches “api”")
        #expect(missed.message == "The search covers only the sessions that are busy or wait for you. \(untold)")
    }

    @Test("only a machine that told so is said to give no change times, whatever its catalog's state")
    internal func timed() async throws {
        defer { test.remove() }
        var quiet = fakeSession(id: "s1")
        let model = try await model([quiet])
        model.recent = .fiveMinutes
        test.connections.receive(.catalog(machineId: "m1", state: .disconnected(reason: "the stream closed")))
        #expect(try noneLeft(model)?.isTimed == true, "the machine has not told yet")
        quiet.statusTimed = true
        test.connections.receive(.tree(machineId: "m1", sessions: [quiet], hint: nil))
        #expect(try noneLeft(model)?.isTimed == true, "no session had a status yet")
        quiet.statusTimed = false
        test.connections.receive(.tree(machineId: "m1", sessions: [quiet], hint: nil))
        #expect(try noneLeft(model)?.isTimed == false)
        var other = fakeSession(id: "s2")
        for told in [true, nil] {
            other.statusTimed = told
            test.connections.receive(.tree(machineId: "m1", sessions: [quiet, other], hint: nil))
            #expect(try noneLeft(model)?.isTimed == true, "a machine that runs both apps times some sessions")
        }
    }

    @Test("a row says the question its session holds, and only such a session has one to open")
    internal func question() async throws {
        defer { test.remove() }
        let model = try await model([TestQuestions.plain(expiresMs: nil), fakeSession(id: "s2")])
        let state = try #require(model.state)
        guard case .sessions(_, _, let others, _) = SessionsBody(state) else {
            Issue.record("not a list")
            return
        }
        #expect(others.map(\.question) == ["Deploy to production?", nil])
        #expect(model.asking("s1")?.id == "s1")
        #expect(model.asking("s2") == nil)
    }

    @Test("a row has the progress of its session's first pane that shows any, until the program clears it")
    internal func progress() async throws {
        defer { test.remove() }
        let model = try await model([fakeSession(id: "s1", paneCount: 2)])
        try await test.connections.attach(machineId: "m1", sessionId: "s1")
        let half = RemoteProgress(state: "set", percent: 50)
        let failed = RemoteProgress(state: "error", percent: nil)
        test.core.emit(
            .sessionLayout(
                machineId: "m1",
                sessionId: "s1",
                layout: RemoteLayout(panes: ["P1", "P2"], primary: "P1", axis: "vertical", shown: true)
            )
        )
        test.core.emit(.paneProgress(machineId: "m1", sessionId: "s1", paneId: "P2", progress: failed))
        await test.settled()
        #expect(model.state?.progress["s1"] == failed)
        test.core.emit(.paneProgress(machineId: "m1", sessionId: "s1", paneId: "P1", progress: half))
        await test.settled()
        #expect(model.state?.progress["s1"] == half)
        test.core.emit(.paneProgress(machineId: "m1", sessionId: "s1", paneId: "P1", progress: nil))
        test.core.emit(.paneProgress(machineId: "m1", sessionId: "s1", paneId: "P2", progress: nil))
        await test.settled()
        #expect(model.state?.progress["s1"] == nil)
    }

    @Test("a program's progress as a row's line shows it")
    internal func work() {
        #expect(RemoteProgress(state: "set", percent: 40).work == WorkProgress(.working, percent: 40))
        #expect(RemoteProgress(state: "indeterminate", percent: 40).work == WorkProgress(.working))
        #expect(RemoteProgress(state: "error", percent: nil).work == WorkProgress(.failed))
        #expect(RemoteProgress(state: "pause", percent: 70).work == WorkProgress(.paused, percent: 70))
    }
}
