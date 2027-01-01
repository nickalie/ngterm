import NgtermCore
import NgtermCoreFakes
import SwiftUI
import Testing
import UIKit

@testable import NgTerm
@testable import NgtermFeatures

/// The sheet over a session that the user leaves for the lists, in the app's frame with a compact width, where the
/// split view keeps the session's view: nothing opens over the lists, nothing is answered, and the sheet is there
/// again with the session.
@MainActor
@Suite("the sheet over a session out of sight")
internal struct PromptOutOfSightTests {
    // names its column in the window's views
    private final class ColumnView: UIView {
        var column: NavigationSplitViewColumn?

        deinit {
            // nothing to release
        }
    }

    private struct ColumnMark: UIViewRepresentable {
        let column: NavigationSplitViewColumn

        func makeUIView(context _: Context) -> ColumnView {
            let view = ColumnView()
            view.column = column
            return view
        }

        func updateUIView(_: ColumnView, context _: Context) {
            // a mark keeps its column
        }
    }

    // `work` attached and on screen in the app's frame
    @MainActor
    private struct Shown {
        let graph: AppGraph
        let core: FakeMobileCore
        let session: SessionModel
        let scaffold: ScaffoldModel
        let window: UIWindow
        let host: UIViewController

        // the answers its origin got
        var answers: [FakeCall] {
            core.calls.filter { ["answerAsk", "answerPick"].contains($0.method) }
        }

        // two steps back, to the machines
        func leave() async throws {
            scaffold.compactColumn = .content
            try await AppWindow.until("the session goes out of sight") { graph.asks.onScreen.isEmpty }
            try await rest(on: .content)
            scaffold.compactColumn = .sidebar
            try await rest(on: .sidebar)
        }

        func comeBack() async throws {
            _ = scaffold.open(SessionWindowID(AppWindow.work))
            try await AppWindow.until("the session on screen") { graph.asks.onScreen == [AppWindow.work] }
            try await rest(on: .detail)
        }

        // a step back before the end of the step to the session can leave its view with no word of its disappearance
        func rest(on column: NavigationSplitViewColumn) async throws {
            try await AppWindow.until("the end of the step to \(column)") {
                AppWindow.views(ColumnView.self, in: window).map(\.column) == [column]
                    && AppWindow.stacks(in: host).allSatisfy { $0.transitionCoordinator == nil }
            }
        }
    }

    private static let ask = FakeSessionWorld.deployAsk
    private static let pick = PickPromptTests.pick
    // long enough for a sheet to come or go, and for a dismissal's answer
    private static let settle = Duration.milliseconds(500)

    private static func open() async throws -> Shown {
        let (graph, core) = try AppWindow.sessionWorld()
        try await AppWindow.attachWork(graph)
        let session = SessionModel(graph: graph, key: AppWindow.work)
        let scaffold = ScaffoldModel(windows: SessionWindows())
        let view = AppScaffold(model: scaffold) {
            ColumnMark(column: .sidebar)
        } sessions: { _ in
            ColumnMark(column: .content)
        } session: { _ in
            ColumnMark(column: .detail).sessionPrompts(graph, of: session)
        } settings: {
            EmptyView()
        } onboarding: {
            EmptyView()
        }
        let (window, host) = try AppWindow.show(view.environment(\.scenePhase, .active))
        window.traitOverrides.horizontalSizeClass = .compact
        try await AppWindow.until("the compact frame") { scaffold.isCompact }
        let shown = Shown(graph: graph, core: core, session: session, scaffold: scaffold, window: window, host: host)
        try await shown.rest(on: .sidebar)
        try await shown.comeBack()
        return shown
    }

    private static func emitAsk(_ shown: Shown) async throws {
        let key = AppWindow.work
        shown.core.emit(.ask(machineId: key.machineId, sessionId: key.sessionId, ask: ask))
        try await AppWindow.until("the ask") { shown.graph.asks.find(key, askId: ask.id) != nil }
    }

    @Test("an ask and a pick that come over the lists open no sheet, and the ask's opens with the session")
    internal func comesOutOfSight() async throws {
        let shown = try await Self.open()
        defer { shown.window.isHidden = true }
        try await shown.leave()
        let key = AppWindow.work
        shown.core.emit(.pick(machineId: key.machineId, sessionId: key.sessionId, pick: Self.pick))
        try await AppWindow.until("the pick") { shown.graph.picks.find(key, pickId: Self.pick.id) != nil }
        try await Self.emitAsk(shown)
        try await Task.sleep(for: Self.settle)
        #expect(shown.host.presentedViewController == nil, "a sheet opened over the lists")

        try await shown.comeBack()
        _ = try await AppWindow.sheet(over: shown.host)
        #expect(shown.answers.isEmpty)
        #expect(shown.graph.picks.find(key, pickId: Self.pick.id) != nil)
    }

    @Test("an ask's sheet that is up as its session goes closes unanswered, and comes back with the session")
    internal func goesWithItsSession() async throws {
        let shown = try await Self.open()
        defer { shown.window.isHidden = true }
        try await Self.emitAsk(shown)
        _ = try await AppWindow.sheet(over: shown.host)

        try await shown.leave()
        try await AppWindow.until("the sheet goes") { shown.host.presentedViewController == nil }
        try await Task.sleep(for: Self.settle)
        #expect(shown.answers.isEmpty, "a sheet that only went out of sight answered")
        #expect(shown.graph.asks.find(AppWindow.work, askId: Self.ask.id) != nil)

        try await shown.comeBack()
        _ = try await AppWindow.sheet(over: shown.host)
        #expect(shown.answers.isEmpty)
    }

    @Test("the compose sheet goes with its session and comes back with its text")
    internal func composeComesBack() async throws {
        let shown = try await Self.open()
        defer { shown.window.isHidden = true }
        try await AppWindow.until("a pane to write for") { shown.session.canCompose }
        shown.session.compose()
        _ = try await AppWindow.sheet(over: shown.host)
        shown.session.composer?.write("make test")

        try await shown.leave()
        try await AppWindow.until("the sheet goes") { shown.host.presentedViewController == nil }
        try await Task.sleep(for: Self.settle)
        #expect(shown.session.composer?.text == "make test")

        try await shown.comeBack()
        let sheet = try await AppWindow.sheet(over: shown.host)
        try await AppWindow.until("the text") {
            AppWindow.views(ComposeTextView.self, in: sheet.view).first?.text == "make test"
        }
    }

    @Test("a sheet over the whole height of a phone on its side leaves the session on screen, and stays")
    internal func staysOnItsSide() async throws {
        let shown = try await Self.open()
        defer { shown.window.isHidden = true }
        shown.window.traitOverrides.verticalSizeClass = .compact
        try await Self.emitAsk(shown)
        let sheet = try await AppWindow.sheet(over: shown.host)
        try await Task.sleep(for: Self.settle)
        #expect(shown.host.presentedViewController === sheet, "the sheet closed or opened again")
        #expect(shown.graph.asks.onScreen == [AppWindow.work])
        #expect(shown.answers.isEmpty)
    }
}
