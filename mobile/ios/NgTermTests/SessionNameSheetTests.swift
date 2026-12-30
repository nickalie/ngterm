import NgtermCoreFakes
import NgtermFeatures
import SwiftUI
import Testing
import UIKit

@testable import NgTerm

/// The sheets of a machine's sessions that take a name, over a window of the app's scene on the fake world's `split`:
/// Return sends the name, the sheet goes once the machine took it, and a swipe sends nothing.
@MainActor
@Suite("the sheets that name a session")
internal struct SessionNameSheetTests {
    // the sessions of `split` in a window
    private struct Listed {
        let model: SessionsModel
        let core: FakeMobileCore
        let window: UIWindow
        let host: UIViewController

        // the creates and renames the machine got
        var named: [FakeCall] {
            core.calls.filter { ["createSession", "renameSession"].contains($0.method) }
        }
    }

    // the sessions of `split`, connected; `onOpen` hears which one opens
    private static func list(onOpen: @escaping @MainActor (String) -> Void) async throws -> Listed {
        let (graph, core) = try AppWindow.sessionWorld()
        graph.start()
        let machineId = FakeSessionWorld.machineId
        try await AppWindow.until("the sessions") { graph.connections.trees[machineId]?.isEmpty == false }
        let model = SessionsModel(graph: graph, machineId: machineId, windows: SessionWindows())
        let view = SessionsView(model: model, machines: MachinesModel(graph: graph), selection: nil) { sessionId in
            onOpen(sessionId)
            return .here
        } onGone: {
            // the machine stays
        }
        let (window, host) = try AppWindow.show(NavigationStack { view })
        return Listed(model: model, core: core, window: window, host: host)
    }

    private static func list() async throws -> Listed {
        try await list { _ in
            // the test opens no session
        }
    }

    @Test("Rename session starts from the session's name, and goes once the machine took the new one")
    internal func rename() async throws {
        let listed = try await Self.list()
        defer { listed.window.isHidden = true }
        listed.model.openRename(sessionId: FakeSessionWorld.sessionId, name: "work")
        let sheet = try await AppWindow.sheet(over: listed.host)
        #expect(AppWindow.titles(in: sheet.view).contains("Rename session"))
        let field = try await AppWindow.field(in: sheet.view)
        #expect(field.text == "work")

        AppWindow.enter("-2", in: field)
        try AppWindow.pressReturn(in: field)
        try await AppWindow.until("the sheet goes") { listed.host.presentedViewController == nil }
        let renamed = FakeCall("renameSession", [FakeSessionWorld.machineId, FakeSessionWorld.sessionId, "work-2"])
        #expect(listed.named == [renamed])
        #expect(listed.model.renaming == nil)
    }

    @Test("New session creates one of the name typed, then opens it")
    internal func create() async throws {
        var opened: [String] = []
        let listed = try await Self.list { opened.append($0) }
        defer { listed.window.isHidden = true }
        listed.model.openNewSession()
        let sheet = try await AppWindow.sheet(over: listed.host)
        #expect(AppWindow.titles(in: sheet.view).contains("New session"))

        let field = try await AppWindow.field(in: sheet.view)
        AppWindow.enter("docs", in: field)
        try AppWindow.pressReturn(in: field)
        try await AppWindow.until("the session opens") { opened == [FakeSessionWorld.copyId] }
        try await AppWindow.until("the sheet goes") { listed.host.presentedViewController == nil }
        #expect(listed.named == [FakeCall("createSession", [FakeSessionWorld.machineId, String?.some("docs")])])
    }

    @Test("a swipe closes either sheet, and names nothing")
    internal func swiped() async throws {
        let listed = try await Self.list()
        defer { listed.window.isHidden = true }
        listed.model.openNewSession()
        _ = try await AppWindow.sheet(over: listed.host)
        try AppWindow.swipeAway(listed.host)
        try await AppWindow.until("New session closes") {
            listed.model.newSession == nil && listed.host.presentedViewController == nil
        }

        listed.model.openRename(sessionId: FakeSessionWorld.sessionId, name: "work")
        _ = try await AppWindow.sheet(over: listed.host)
        try AppWindow.swipeAway(listed.host)
        try await AppWindow.until("Rename session closes") {
            listed.model.renaming == nil && listed.host.presentedViewController == nil
        }
        #expect(listed.named.isEmpty)
    }
}
