import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgtermFeatures

/// The page sessions that the user opens from a list: opened, held, lost, refused, ended and left.
@MainActor
@Suite("the page sessions")
internal struct PageSessionsTests {
    private static let key = SessionKey(machineId: "m1", sessionId: "s3")

    private let world = SessionWorld()

    private var pages: Pages {
        world.graph.pages
    }

    private var attached: AttachedSessions {
        world.graph.attachedSessions
    }

    private var calls: [String] {
        world.core.calls.map(\.method).filter { $0.hasSuffix("PageSession") }
    }

    // build-01 connected, with the session `api` and the page session `docs`
    private func connect() async throws {
        try await world.attach([], of: ["s1"])
        world.core.sessions["m1"]?.append(fakeSession(id: "s3", name: "docs", page: "url"))
        await world.emit(.tree(machineId: "m1", sessions: world.core.sessions["m1"] ?? [], hint: nil))
    }

    private func tell(_ state: PageSessionState) async {
        await world.emit(.pageSession(machineId: "m1", sessionId: "s3", state: state))
    }

    private func arrive() async {
        let page = fakePage(id: "docs", sessionId: "s3", isSession: true, name: "docs")
        await world.emit(.pageOpened(page: page, setup: fakePageSetup()))
        await tell(.live)
    }

    @Test("a tap on a page's row opens its page, not a terminal, and the row then reads attached")
    internal func opened() async throws {
        defer { world.remove() }
        try await connect()
        let model = SessionsModel(graph: world.graph, machineId: "m1", windows: SessionWindows())
        var opened = 0
        await model.attach(sessionId: "s3") {
            opened += 1
            return .here
        }.value
        #expect(opened == 1)
        #expect(model.notice == nil)
        #expect(world.core.calls.contains(FakeCall("openPageSession", ["m1", "s3"])))
        #expect(!world.core.calls.contains { $0.method == "attachSession" })
        #expect(attached.sessions.map(\.key) == [Self.key])
        await arrive()
        #expect(pages.sessions[Self.key] == .live)
        #expect(pages.page(of: Self.key)?.id == "docs")
        #expect(pages.page(over: Self.key) == nil)
        model.detach(sessionId: "s3")
        await world.test.settled()
        #expect(calls == ["openPageSession", "closePageSession"])
        #expect(pages.pages.isEmpty)
        #expect(attached.sessions.isEmpty)
    }

    @Test("a page session held open is not opened twice")
    internal func heldOnce() async throws {
        defer { world.remove() }
        try await connect()
        pages.open(Self.key)
        await arrive()
        pages.open(Self.key)
        #expect(calls == ["openPageSession"])
    }

    @Test("a page that lost its connection stays, and is live again once the core has it back")
    internal func reconnecting() async throws {
        defer { world.remove() }
        try await connect()
        pages.open(Self.key)
        await arrive()
        await tell(.reconnecting)
        #expect(pages.sessions[Self.key] == .reconnecting)
        #expect(pages.page(of: Self.key) != nil)
        #expect(pages.isHolding)
        await tell(.live)
        #expect(pages.sessions[Self.key] == .live)
    }

    @Test("a refused page session says why, and Retry opens it again")
    internal func refused() async throws {
        defer { world.remove() }
        try await connect()
        pages.open(Self.key)
        await tell(.failed(reason: "the machine did not answer in time"))
        #expect(pages.sessions[Self.key] == .failed(reason: "the machine did not answer in time"))
        #expect(!pages.isHolding)
        #expect(attached.sessions.isEmpty)
        pages.open(Self.key)
        #expect(calls == ["openPageSession", "openPageSession"])
        #expect(pages.sessions[Self.key]?.isHeld == true)
    }

    @Test("a page session that ended on its machine reads gone until it is closed here")
    internal func ended() async throws {
        defer { world.remove() }
        try await connect()
        pages.open(Self.key)
        await arrive()
        await world.emit(.pageClosed(machineId: "m1", sessionId: "s3", pageId: "docs", end: .takenBack))
        #expect(pages.sessions[Self.key] == .gone)
        #expect(!pages.isHolding)
        pages.leave(Self.key)
        #expect(pages.sessions.isEmpty)
    }

    @Test("what the core still says of a page session left meanwhile changes nothing")
    internal func leftBehind() async throws {
        defer { world.remove() }
        try await connect()
        pages.open(Self.key)
        pages.leave(Self.key)
        await tell(.live)
        await tell(.failed(reason: "the machine closed the connection"))
        #expect(pages.sessions.isEmpty)
    }

    @Test("a page session whose page closes itself is left, and stays on its machine")
    internal func closedItself() async throws {
        defer { world.remove() }
        try await connect()
        pages.open(Self.key)
        await arrive()
        try #require(world.test.browsers.made["docs"]).closeItself()
        await world.test.settled()
        #expect(calls == ["openPageSession", "closePageSession"])
        #expect(pages.sessions.isEmpty)
        #expect(pages.pages.isEmpty)
    }

    @Test("an edit of where the machine is leaves its page sessions")
    internal func edited() async throws {
        defer { world.remove() }
        try await connect()
        pages.open(Self.key)
        await arrive()
        let edited = TestGraph.machine(id: "m1", label: "build-01", host: "build-02.lan", keyId: "k1").core
        await world.test.connections.connect(edited).value
        await world.test.settled()
        #expect(pages.sessions.isEmpty)
        #expect(!pages.isHolding)
    }

    @Test("a disconnect of the machine leaves its page sessions")
    internal func disconnected() async throws {
        defer { world.remove() }
        try await connect()
        pages.open(Self.key)
        await arrive()
        world.test.connections.disconnect(machineId: "m1")
        await world.test.settled()
        #expect(pages.sessions.isEmpty)
        #expect(pages.pages.isEmpty)
    }
}
