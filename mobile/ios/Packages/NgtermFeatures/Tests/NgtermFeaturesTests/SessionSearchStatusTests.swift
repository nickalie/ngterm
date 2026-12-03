import NgtermCoreFakes
import Testing

@testable import NgtermFeatures

/// The session search reads the status word a row shows ("Working", "Waiting", "Done"), not the origin's name for the
/// status, on a machine's sessions and on the attached sessions alike.
@MainActor
@Suite("the session search by status word")
internal struct SessionSearchStatusTests {
    // the statuses as the origin names them; the last one this build doesn't know
    private static let statuses = ["s1": "active", "s2": "blocked", "s3": "completed", "s4": "reviewing"]

    // what each query finds: the row's word for each state, case aside; the origin's names for the known ones none
    private static let finds: [(String, [String])] = [
        ("working", ["s1"]), ("WAITING", ["s2"]), ("Done", ["s3"]), ("reviewing", ["s4"]),
        ("active", []), ("blocked", []), ("completed", []),
    ]

    private let test = TestGraph()

    // m1 with a session for each of `statuses`, connected and listed
    private func connected() async throws {
        try test.seed(TestGraph.machine(keyId: "k1"))
        test.core.sessions["m1"] = Self.statuses.keys.sorted().map { id in
            var session = fakeSession(id: id)
            session.status = Self.statuses[id]
            return session
        }
        await test.connections.connect(TestGraph.machine(keyId: "k1").core).value
        await test.settled()
    }

    @Test("a machine's sessions: each status word its rows show finds its session")
    internal func machineList() async throws {
        defer { test.remove() }
        try await connected()
        let model = SessionsModel(graph: test.graph, machineId: "m1", windows: SessionWindows())
        for (query, found) in Self.finds {
            model.query = query
            #expect(model.state?.filter?.rows.map(\.id) == found, "\(query)")
        }
    }

    @Test("the attached sessions: each status word their rows show finds its session")
    internal func attachedList() async throws {
        defer { test.remove() }
        try await connected()
        for id in Self.statuses.keys.sorted() {
            try await test.connections.attach(machineId: "m1", sessionId: id)
        }
        for (query, found) in Self.finds {
            let rows = test.graph.attachedSessions.shown(of: "m1", query: query, collapsed: [])
            #expect(rows.map(\.key.sessionId) == found, "\(query)")
        }
    }
}
