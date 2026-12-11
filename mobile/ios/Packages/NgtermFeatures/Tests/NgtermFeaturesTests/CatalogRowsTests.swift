import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgtermFeatures

/// A headless machine's catalog on its sessions screen: the stream's state as a banner, ended and page rows marked and
/// never attached, and Rename session.
@MainActor
@Suite("a headless machine's catalog rows")
internal struct CatalogRowsTests {
    private let test = TestGraph()
    private let windows = SessionWindows()

    private func model() -> SessionsModel {
        SessionsModel(graph: test.graph, machineId: "m1", windows: windows)
    }

    // m1 with `sessions`, connected and listed
    private func connected(_ sessions: [RemoteSession]) async throws {
        try test.seed(TestGraph.machine(keyId: "k1"))
        test.core.sessions["m1"] = sessions
        await test.connections.connect(TestGraph.machine(keyId: "k1").core).value
        await test.settled()
    }

    // the list's lines, attached group first
    private func lines(_ model: SessionsModel) throws -> [SessionLine] {
        guard case .sessions(let attached, _, let others, _) = SessionsBody(try #require(model.state)) else {
            return []
        }
        return attached + others
    }

    @Test("the catalog's state reaches the screen, and goes with the machine's connection")
    internal func catalogState() async throws {
        defer { test.remove() }
        try await connected([fakeSession(id: "s1")])
        let model = model()
        #expect(model.state?.catalog == nil)
        test.core.emit(.catalog(machineId: "m1", state: .disconnected(reason: "the stream closed")))
        await test.settled()
        #expect(model.state?.catalog == .disconnected(reason: "the stream closed"))
        test.core.emit(.catalog(machineId: "m1", state: .connected))
        await test.settled()
        #expect(model.state?.catalog == .connected)
        test.connections.disconnect(machineId: "m1")
        #expect(test.connections.catalogs["m1"] == nil)
        // told before the disconnect, delivered after it: about a connection that is gone
        test.core.emit(.catalog(machineId: "m1", state: .connecting))
        await test.settled()
        #expect(test.connections.catalogs["m1"] == nil)
    }

    @Test("an edit drops the old catalog, and a late word of it revives nothing until the core has the edit")
    internal func editedMachine() async throws {
        defer { test.remove() }
        try await connected([fakeSession(id: "s1")])
        test.core.emit(.catalog(machineId: "m1", state: .disconnected(reason: "the stream closed")))
        await test.settled()
        let gate = test.core.hold("connect")
        let edited = TestGraph.machine(id: "m1", label: "build-01", host: "build-02.lan", keyId: "k1").core
        let connecting = test.connections.connect(edited)
        #expect(test.connections.catalogs["m1"] == nil)
        test.core.emit(.catalog(machineId: "m1", state: .connecting))
        await test.settled()
        #expect(test.connections.catalogs["m1"] == nil)
        // the core starts the new catalog in the listing, before the listing answers
        let listing = test.core.hold("listSessions")
        gate.open()
        await listing.reached()
        test.core.emit(.catalog(machineId: "m1", state: .connecting))
        await test.settled()
        #expect(test.connections.catalogs["m1"] == .connecting)
        listing.open()
        await connecting.value
        #expect(test.connections.catalogs["m1"] == .connecting)
    }

    @Test("an edit whose connect fails holds the catalog no longer")
    internal func failedEdit() async throws {
        defer { test.remove() }
        try await connected([fakeSession(id: "s1")])
        test.core.failNext("connect", with: .Unreachable(reason: "build-02.lan:22: connection refused"))
        let edited = TestGraph.machine(id: "m1", label: "build-01", host: "build-02.lan", keyId: "k1").core
        await test.connections.connect(edited).value
        #expect(test.connections.catalogs["m1"] == nil)
        test.core.emit(.catalog(machineId: "m1", state: .connecting))
        await test.settled()
        #expect(test.connections.catalogs["m1"] == .connecting)
    }

    @Test("the banner names the live list, with the core's reason as a sentence that keeps the host's case")
    internal func notice() {
        #expect(CatalogNotice(.connected, machine: "build-01") == nil)
        let connecting = CatalogNotice(.connecting, machine: "build-01")
        #expect(connecting?.tone == .connecting)
        #expect(connecting?.message == "Connecting the live list")
        #expect(connecting?.note == "Changes on build-01 show here once it connects.")
        let down = CatalogNotice(.disconnected(reason: "the stream closed"), machine: "build-01")
        #expect(down?.tone == .offline)
        #expect(down?.message == "The live list is disconnected")
        #expect(down?.note == "The stream closed. Retrying.")
        let silent = CatalogNotice(.disconnected(reason: "build-01 did not answer"), machine: "build-01")
        #expect(silent?.note == "build-01 did not answer. Retrying.")
        let refused = CatalogNotice(
            .refused(reason: "build-01 runs an ngterm without a catalog; a live session list needs ngterm-headless"),
            machine: "build-01"
        )
        #expect(refused?.tone == .attention)
        #expect(refused?.message == "The list doesn't update live")
        #expect(
            refused?.note == "build-01 runs an ngterm without a catalog; a live session list needs ngterm-headless.")
    }

    @Test("an ended row and a page row say what they are, and take no attach or duplicate")
    internal func markedRows() async throws {
        defer { test.remove() }
        try await connected([
            fakeSession(id: "s1", name: "api"),
            fakeSession(id: "s2", name: "old", ended: true),
            fakeSession(id: "s3", name: "notes", page: "file"),
            fakeSession(id: "s4", name: "docs", page: "url"),
        ])
        let rows = try lines(model())
        #expect(rows.map(\.line) == ["/home/fake", "Ended on build-01", "File page", "Web page"])
        #expect(rows.map(\.isAttachable) == [true, false, false, false])
        #expect(rows.map(\.canDuplicate) == [true, false, false, false])
        #expect(rows[0].menu == [.attach, .duplicate, .chatView, .rename, .end])
        #expect(rows.dropFirst().map(\.menu) == Array(repeating: [.rename, .end], count: 3))
        let attached = SessionLine(session: rows[0].session, companionOf: nil, isAttached: true, isEnding: false)
        #expect(attached.menu == [.detach, .duplicate, .chatView, .rename, .end])
        let live = SessionModel(graph: test.graph, key: SessionKey(machineId: "m1", sessionId: "s1"))
        #expect(!live.isEnded)
        #expect(live.menu(hasWindows: false) == [.detach, .duplicate, .chatView, .end])
        #expect(live.menu(hasWindows: true) == [.detach, .duplicate, .newWindow, .chatView, .end])
    }

    @Test("an attach of a page row or an ended one opens nothing and says why in the core's words")
    internal func attachRefused() async throws {
        defer { test.remove() }
        try await connected([
            fakeSession(id: "s2", name: "old", ended: true),
            fakeSession(id: "s3", name: "notes", page: "url"),
        ])
        let model = model()
        var opened = 0
        await model.attach(sessionId: "s3") {
            opened += 1
            return .here
        }.value
        #expect(model.notice == "notes is a page on build-01; \(FakeMobileCore.pagesNotShown)")
        await model.attach(sessionId: "s2") {
            opened += 1
            return .here
        }.value
        #expect(model.notice == "the session has ended on build-01")
        #expect(opened == 0)
        #expect(test.connections.attached["m1"] == nil)
    }

    @Test("an ended row whose server scratch runs says it ended, and a tap attaches and opens it")
    internal func endedRowWithScratch() async throws {
        defer { test.remove() }
        try await connected([fakeSession(id: "s2", name: "old", ended: true, scratch: "SCRATCH")])
        let model = model()
        let row = try #require(try lines(model).first)
        #expect(row.line == "Ended on build-01")
        #expect(row.isAttachable)
        #expect(!row.canDuplicate)
        #expect(row.menu == [.attach, .rename, .end])
        let attached = SessionLine(session: row.session, companionOf: nil, isAttached: true, isEnding: false)
        #expect(attached.menu == [.detach, .rename, .end])
        var opened = 0
        await model.attach(sessionId: "s2") {
            opened += 1
            return .here
        }.value
        #expect(model.notice == nil)
        #expect(opened == 1)
        #expect(test.connections.attached["m1"] == ["s2"])
        let ended = SessionModel(graph: test.graph, key: SessionKey(machineId: "m1", sessionId: "s2"))
        #expect(ended.isEnded)
        #expect(ended.menu(hasWindows: false) == [.detach, .end])
        #expect(ended.menu(hasWindows: true) == [.detach, .newWindow, .end])
    }

    @Test("the list follows the machine's trees as they come, with no refresh")
    internal func liveTree() async throws {
        defer { test.remove() }
        try await connected([fakeSession(id: "s1", name: "api")])
        let model = model()
        let lists = test.core.calls.count { $0.method == "listSessions" }
        test.core.emit(
            .tree(
                machineId: "m1",
                sessions: [fakeSession(id: "s2", name: "web"), fakeSession(id: "s1", name: "api", ended: true)],
                hint: nil
            )
        )
        await test.settled()
        #expect(try lines(model).map(\.session.name) == ["web", "api"])
        #expect(try lines(model).map(\.isAttachable) == [true, false])
        #expect(test.core.calls.count { $0.method == "listSessions" } == lists)
    }

    @Test("Rename session renames it there, closes its sheet, and the list shows the new name")
    internal func rename() async throws {
        defer { test.remove() }
        try await connected([fakeSession(id: "s1", name: "api")])
        let model = model()
        model.openRename(sessionId: "s1", name: "api")
        #expect(model.rename(to: "  ") == nil)
        #expect(model.rename(to: "api") == nil)
        let renaming = model.rename(to: " web ")
        #expect(model.renaming?.isRunning == true)
        #expect(model.rename(to: "other") == nil)
        await renaming?.value
        await test.settled()
        #expect(model.renaming == nil)
        #expect(model.state?.sessions.map(\.name) == ["web"])
        #expect(test.core.calls.last == FakeCall("renameSession", ["m1", "s1", "web"]))
    }

    @Test("a rename that fails says why in its sheet, or as a notice once the sheet is closed")
    internal func renameFails() async throws {
        defer { test.remove() }
        try await connected([fakeSession(id: "s1", name: "api")])
        let model = model()
        let unknown = "build-01 did not answer Rename Session; its outcome is unknown until build-01 can be asked"
        test.core.failNext("renameSession", with: .Remote(reason: unknown))
        model.openRename(sessionId: "s1", name: "api")
        await model.rename(to: "web")?.value
        #expect(model.renaming == RenameState(sessionId: "s1", name: "api", failure: unknown))
        #expect(model.notice == nil)
        test.core.failNext("renameSession", with: .Remote(reason: "no session s1"))
        let gate = test.core.hold("renameSession")
        let renaming = model.rename(to: "web")
        model.closeRename()
        gate.open()
        await renaming?.value
        #expect(model.renaming == nil)
        #expect(model.notice == "no session s1")
        #expect(model.state?.sessions.map(\.name) == ["api"])
    }

    @Test("Rename takes a name that is neither blank nor the one the session has, while no rename runs")
    internal func takesRename() {
        let open = RenameState(sessionId: "s1", name: "api")
        #expect(open.takesRename("web"))
        #expect(!open.takesRename(" api "))
        #expect(!open.takesRename(" "))
        #expect(!RenameState(sessionId: "s1", name: "api", isRunning: true).takesRename("web"))
    }
}
