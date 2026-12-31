import Foundation
import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgTerm

/// The fake world's pages, which the UI tests of the pages rely on: `guide.html` over `work`, the page session `docs`,
/// the files that both read, and what each cue does to them.
@MainActor
@Suite("the fake world's pages")
internal struct FakePagesWorldTests {
    private static let guideId = "guide"
    private static let machineId = FakeSessionWorld.machineId
    private static let sessionId = FakeSessionWorld.sessionId
    // what the stream of `work` says before its page
    private static let connected = MobileEvent.sessionConnection(
        machineId: machineId,
        sessionId: sessionId,
        state: .connected
    )

    private let core = FakeMobileCore()
    private let taken = HeldCues()
    private let link = HeldCues()

    // the core with `work` and the pages: `taken` holds the step that takes `guide.html` back, `link` every other step
    private func seed() {
        core.connected = [Self.machineId]
        core.sessions[Self.machineId] = [fakeSession(id: Self.sessionId)]
        core.attachEvents[Self.sessionId] = [Self.connected]
        FakePagesWorld.seed(core) { [taken, link] cue in
            await (cue == .pageTaken ? taken : link).next(cue)
        }
    }

    private func attachWork() async throws {
        _ = try await core.listSessions(machineId: Self.machineId)
        try await core.attachSession(machineId: Self.machineId, sessionId: Self.sessionId)
    }

    private func openDocs() throws {
        try core.openPageSession(machineId: Self.machineId, sessionId: FakePagesWorld.docsId)
    }

    // the states of the page session `docs` told so far, oldest first
    private func states() -> [PageSessionState] {
        core.emitted.compactMap { event in
            guard case .pageSession(Self.machineId, FakePagesWorld.docsId, let state) = event else {
                return nil
            }
            return state
        }
    }

    // the address that the web view of `pageId` was last told to load
    private func address(of pageId: String) throws -> String {
        let addresses = core.emitted.compactMap { event -> String? in
            guard case .pageCommand(pageId, .load(let address)) = event else {
                return nil
            }
            return address
        }
        return try #require(addresses.last, "no page \(pageId) to load")
    }

    // the HTML that the core gives `pageId` at `address`
    private func html(_ pageId: String, at address: String) async throws -> String {
        let file = try await core.pageResource(pageId: pageId, address: address)
        #expect(file.mimeType == "text/html")
        return try #require(String(bytes: file.bytes, encoding: .utf8))
    }

    @Test("asked by the launch, split lists the page session docs after work")
    internal func listed() throws {
        let graph = CoreChoice(arguments: [
            CoreChoice.fakeArgument, CoreChoice.fakeKeyArgument, CoreChoice.fakeSessionArgument,
            CoreChoice.fakePagesArgument,
        ]).graph
        let launched = try #require(graph.connections.core as? FakeMobileCore)
        let sessions = launched.sessions[Self.machineId] ?? []
        #expect(sessions.map(\.id) == [Self.sessionId, FakePagesWorld.docsId])
        #expect(sessions.map(\.page) == [nil, "file"])
    }

    @Test("guide.html opens over work as it is attached, after what its stream says, and loads its first step")
    internal func guideOpens() async throws {
        seed()
        #expect(core.openPages.isEmpty)
        try await attachWork()
        var guide = fakePage(
            id: Self.guideId,
            machineId: Self.machineId,
            sessionId: Self.sessionId,
            name: "guide.html"
        )
        guide.navigation = true
        let told: [MobileEvent] = [
            Self.connected,
            .pageOpened(page: guide, setup: fakePageSetup()),
            .pageCommand(pageId: Self.guideId, command: .load(address: "ngterm-page://guide/index.html")),
        ]
        #expect(Array(core.emitted.suffix(told.count)) == told)
        #expect(core.openPages == [Self.guideId: guide])
    }

    @Test("the first step of guide.html links to the second, and docs has a page of its own")
    internal func files() async throws {
        seed()
        try await attachWork()
        let firstAddress = try address(of: Self.guideId)
        let first = try await html(Self.guideId, at: firstAddress)
        #expect(first.contains("<title>First step</title>"))
        #expect(first.contains("<h1>Split a session</h1>"))
        let href = try #require(first.firstMatch(of: /<a href='([^']+)'>Go to the second step</), "no link").output.1
        let secondAddress = try #require(URL(string: String(href), relativeTo: URL(string: firstAddress)))
        let second = try await html(Self.guideId, at: secondAddress.absoluteString)
        #expect(second.contains("<title>Second step</title>"))
        #expect(second.contains("<h1>Close the split</h1>"))

        try openDocs()
        let docs = try await html(FakePagesWorld.docsId, at: try address(of: FakePagesWorld.docsId))
        #expect(docs.contains("<title>The docs</title>"))
        #expect(docs.contains("<h1>All the docs</h1>"))
    }

    @Test("docs opens as a page session: its page, the page's load, then its connection live")
    internal func docsOpens() throws {
        seed()
        try openDocs()
        let docs = fakePage(
            id: FakePagesWorld.docsId,
            machineId: Self.machineId,
            sessionId: FakePagesWorld.docsId,
            isSession: true,
            name: "docs"
        )
        let told: [MobileEvent] = [
            .pageSession(machineId: Self.machineId, sessionId: FakePagesWorld.docsId, state: .opening),
            .pageOpened(page: docs, setup: fakePageSetup()),
            .pageCommand(pageId: FakePagesWorld.docsId, command: .load(address: "ngterm-page://docs/index.html")),
            .pageSession(machineId: Self.machineId, sessionId: FakePagesWorld.docsId, state: .live),
        ]
        #expect(core.emitted == told)
    }

    @Test("the origin takes guide.html back on the cue pageTaken, and leaves docs open")
    internal func guideTaken() async throws {
        seed()
        try await attachWork()
        try openDocs()
        try await AppWindow.until("no step waits for pageTaken") { taken.asked == [.pageTaken] }
        #expect(Set(core.openPages.keys) == [Self.guideId, FakePagesWorld.docsId])

        taken.letOn()
        try await AppWindow.until("guide.html stayed") { core.openPages[Self.guideId] == nil }
        let end = MobileEvent.pageClosed(
            machineId: Self.machineId,
            sessionId: Self.sessionId,
            pageId: Self.guideId,
            end: .takenBack
        )
        #expect(core.emitted.last == end)
        #expect(Set(core.openPages.keys) == [FakePagesWorld.docsId])
    }

    @Test("the connection of docs goes on the cue pageLost and is live again on pageBack, and its page stays")
    internal func docsReconnects() async throws {
        seed()
        try openDocs()
        try await AppWindow.until("no step waits for pageLost") { link.asked == [.pageLost] }
        #expect(states() == [.opening, .live])

        link.letOn()
        try await AppWindow.until("no step waits for pageBack") { link.asked == [.pageLost, .pageBack] }
        #expect(states() == [.opening, .live, .reconnecting])
        #expect(core.openPages[FakePagesWorld.docsId] != nil)

        link.letOn()
        try await AppWindow.until("docs did not come back") { states().count > 3 }
        #expect(states() == [.opening, .live, .reconnecting, .live])
        #expect(core.openPages[FakePagesWorld.docsId] != nil)
    }
}
