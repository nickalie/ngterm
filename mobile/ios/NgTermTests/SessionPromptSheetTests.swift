import NgtermCore
import NgtermCoreFakes
import SwiftUI
import Testing
import UIKit

@testable import NgTerm
@testable import NgtermFeatures

/// The one sheet over a session, in a window of the app's scene on the fake world's `work`: what a swipe answers for
/// an ask and a pick, and the compose sheet, which gives way to an ask and keeps its text.
@MainActor
@Suite("the sheet over a session")
internal struct SessionPromptSheetTests {
    // `work` attached, with the window its sheets show over
    private struct Session {
        let graph: AppGraph
        let core: FakeMobileCore
        let model: SessionModel
        let window: UIWindow
        let host: UIViewController

        // the answers its origin got
        var answers: [FakeCall] {
            core.calls.filter { ["answerAsk", "answerPick"].contains($0.method) }
        }
    }

    private static let pane = PaneRef(
        machineId: FakeSessionWorld.machineId,
        sessionId: FakeSessionWorld.sessionId,
        paneId: "P1"
    )
    private static let size = PaneSize(cols: 40, rows: 12, cellWidth: 16, cellHeight: 32)
    private static let ask = FakeSessionWorld.deployAsk

    private static func open() async throws -> Session {
        let (graph, core) = try AppWindow.sessionWorld()
        try await AppWindow.attachWork(graph)
        let model = SessionModel(graph: graph, key: AppWindow.work)
        let view = Color.clear.sessionPrompts(graph, of: model)
        // only a session on screen answers for a swipe
        let (window, host) = try AppWindow.show(view.environment(\.scenePhase, .active))
        return Session(graph: graph, core: core, model: model, window: window, host: host)
    }

    // the text of the compose sheet over `host`, once it is up
    private static func editor(over host: UIViewController) async throws -> ComposeTextView {
        var found: ComposeTextView?
        try await AppWindow.until("the compose sheet") {
            guard AppWindow.showsSheet(host), let sheet = host.presentedViewController else {
                return false
            }
            found = AppWindow.views(ComposeTextView.self, in: sheet.view).first
            return found != nil
        }
        return try #require(found)
    }

    // the compose sheet of the first pane, holding `text`
    private static func compose(_ text: String, in session: Session) async throws {
        try await AppWindow.until("a pane to write for") { session.model.canCompose }
        session.model.compose()
        AppWindow.enter(text, in: try await editor(over: session.host))
        try await AppWindow.until("the draft") { session.graph.drafts.text(for: pane) == text }
    }

    @Test("a swipe answers an ask as Escape, once")
    internal func askSwiped() async throws {
        let session = try await Self.open()
        defer { session.window.isHidden = true }
        let key = AppWindow.work
        session.core.emit(.ask(machineId: key.machineId, sessionId: key.sessionId, ask: Self.ask))
        _ = try await AppWindow.sheet(over: session.host)

        try AppWindow.swipeAway(session.host)
        try await AppWindow.until("the ask ends") { session.graph.asks.find(key, askId: Self.ask.id) == nil }
        let escaped = AskReply(button: nil, text: nil, selected: nil)
        #expect(session.answers == [FakeCall("answerAsk", [key.machineId, key.sessionId, Self.ask.id, escaped])])
        try await AppWindow.until("the sheet goes") { session.host.presentedViewController == nil }
    }

    @Test("a swipe cancels a pick, once")
    internal func pickSwiped() async throws {
        let session = try await Self.open()
        defer { session.window.isHidden = true }
        let key = AppWindow.work
        let pick = PickPromptTests.pick
        session.core.emit(.pick(machineId: key.machineId, sessionId: key.sessionId, pick: pick))
        _ = try await AppWindow.sheet(over: session.host)

        try AppWindow.swipeAway(session.host)
        try await AppWindow.until("the pick ends") { session.graph.picks.find(key, pickId: pick.id) == nil }
        let cancelled = FakeCall("answerPick", [key.machineId, key.sessionId, pick.id, PickReply.cancelled])
        #expect(session.answers == [cancelled])
        try await AppWindow.until("the sheet goes") { session.host.presentedViewController == nil }
    }

    @Test("a swipe closes the compose sheet and keeps its text for the next one on its pane")
    internal func composeSwiped() async throws {
        let session = try await Self.open()
        defer { session.window.isHidden = true }
        try await Self.compose("make test", in: session)
        let sheet = try await AppWindow.sheet(over: session.host)
        #expect(AppWindow.titles(in: sheet.view).contains("Text for work"))

        try AppWindow.swipeAway(session.host)
        try await AppWindow.until("the sheet goes") {
            session.model.composer == nil && session.host.presentedViewController == nil
        }
        session.model.compose()
        #expect(try await Self.editor(over: session.host).text == "make test")
        #expect(session.answers.isEmpty)
    }

    @Test("an ask takes the compose sheet's place, and the text comes back once it is answered")
    internal func composeGivesWay() async throws {
        let session = try await Self.open()
        defer { session.window.isHidden = true }
        try await Self.compose("make test", in: session)
        let key = AppWindow.work
        session.core.emit(.ask(machineId: key.machineId, sessionId: key.sessionId, ask: Self.ask))
        try await AppWindow.until("the ask's sheet") {
            guard AppWindow.showsSheet(session.host), let sheet = session.host.presentedViewController else {
                return false
            }
            return AppWindow.views(ComposeTextView.self, in: sheet.view).isEmpty
        }

        let deploy = AskReply(button: "deploy", text: nil, selected: nil)
        session.graph.asks.answer(key, askId: Self.ask.id, reply: deploy)
        #expect(try await Self.editor(over: session.host).text == "make test")
        #expect(session.answers.count == 1, "only the user's answer went")
    }

    @Test("text that can run a command asks first, a no leaves it in the sheet, and a yes pastes it")
    internal func composeAsksFirst() async throws {
        let session = try await Self.open()
        defer { session.window.isHidden = true }
        session.graph.panes.show(Self.pane, size: Self.size)
        try await AppWindow.until("the pane") { session.graph.panes.shown[Self.pane] != nil }
        let text = "make\nmake install"
        try await Self.compose(text, in: session)
        try await AppWindow.until("the pane takes typing") { session.model.composeBlock == nil }

        session.model.insertDraft(allowUnsafe: false)
        let alert = try await AppWindow.alert(over: session.host)
        #expect(alert.title == "Paste text that can run a command?")
        #expect(alert.message?.contains("make install") == true, "it shows what would run")
        #expect(Set(alert.actions.compactMap(\.title)) == ["Cancel", "Paste"])
        session.model.composer?.refuse()
        try await AppWindow.until("the alert goes") { alert.presentingViewController == nil }
        #expect(try await Self.editor(over: session.host).text == text)

        session.model.insertDraft(allowUnsafe: true)
        try await AppWindow.until("the sheet goes") { session.host.presentedViewController == nil }
        let terminal = try #require(session.graph.panes.shown[Self.pane]?.client as? FakePane)
        #expect(terminal.inputs.contains(.paste(text: text, allowUnsafe: true)))
        #expect(session.graph.drafts.text(for: Self.pane).isEmpty)
    }
}
