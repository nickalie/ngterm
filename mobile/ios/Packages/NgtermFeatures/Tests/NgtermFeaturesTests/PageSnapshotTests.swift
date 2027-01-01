import NgtermCore
import NgtermCoreFakes
import SwiftUI
import Testing

@testable import NgtermFeatures

/// Goldens of a page over a session, over one pane, hidden, asking for files and failed, and of a page session.
///
/// A plain ground stands in for the web view, whose drawing is WebKit's.
@MainActor
@Suite("page snapshots")
internal struct PageSnapshotTests {
    private static let docs = SessionKey(machineId: "m1", sessionId: "s3")

    private static let phone = ScaffoldShot(device: .phone, isDark: false, isAccessibility: false)
    private static let tablet = ScaffoldShot(device: .tablet, isDark: false, isAccessibility: false)

    private let world = SessionWorld()

    // the session attached as a split with `page` open in it
    private func split(_ page: RemotePage) async throws {
        try await world.attach()
        await world.stream(SessionWorld.split("vertical"))
        await world.show("P1", "P2")
        await world.emit(.pageOpened(page: page, setup: fakePageSetup()))
    }

    private func guide(paneId: String? = nil) -> RemotePage {
        var page = fakePage(paneId: paneId, load: .loaded)
        page.title = "How to split a session"
        page.navigation = true
        page.canGoBack = true
        return page
    }

    @Test("a page over the whole session", arguments: ScaffoldShot.all)
    internal func whole(shot: ScaffoldShot) async throws {
        defer { world.remove() }
        try await split(guide())
        await SessionShot.check(world, named: "page", shot: shot, hasTerminals: true)
    }

    @Test("a page over one pane of a split")
    internal func pane() async throws {
        defer { world.remove() }
        try await split(guide(paneId: "P1"))
        await SessionShot.check(world, named: "page-pane", shot: Self.tablet, hasTerminals: true)
    }

    @Test("a hidden page's strip over the session")
    internal func hidden() async throws {
        defer { world.remove() }
        var page = guide()
        page.hidden = true
        try await split(page)
        await SessionShot.check(world, named: "page-hidden", shot: Self.phone, hasTerminals: true)
    }

    @Test("a page that asks for files", arguments: ScreenVariant.allCases)
    internal func files(variant: ScreenVariant) async throws {
        defer { world.remove() }
        var page = guide()
        page.wantsFiles = true
        try await split(page)
        try check("page-files", variant)
    }

    @Test("a page that loads, and one that failed", arguments: ScreenVariant.allCases)
    internal func loads(variant: ScreenVariant) async throws {
        defer { world.remove() }
        try await split(fakePage())
        try check("page-loading", variant)
        var failed = fakePage(load: .failed(reason: "no such file"))
        failed.searchable = true
        await world.emit(.pageChanged(page: failed))
        try check("page-failed", variant)
        failed.contentShown = true
        await world.emit(.pageChanged(page: failed))
        try check("page-reload-failed", variant)
    }

    private func check(_ name: String, _ variant: ScreenVariant) throws {
        let open = try #require(world.graph.pages.page(over: SessionWorld.key))
        ScreenSnapshot.check(PageCover(shown: open, pages: world.graph.pages), named: name, variant: variant)
    }

    @Test("a page session opening, live, reconnecting, refused and gone", arguments: ScreenVariant.allCases)
    internal func session(variant: ScreenVariant) async throws {
        defer { world.remove() }
        try await world.attach([], of: ["s1"])
        let row = fakeSession(id: "s3", name: "docs", page: "url")
        await world.emit(.tree(machineId: "m1", sessions: [row], hint: nil))
        world.graph.pages.open(Self.docs)
        await world.test.settled()
        checkSession("page-session-opening", variant)
        let page = fakePage(id: "docs", sessionId: "s3", isSession: true, name: "docs", load: .loaded)
        await world.emit(.pageOpened(page: page, setup: fakePageSetup()))
        let states: [(String, PageSessionState)] = [
            ("page-session", .live),
            ("page-session-reconnecting", .reconnecting),
        ]
        for (name, state) in states {
            await world.emit(.pageSession(machineId: "m1", sessionId: "s3", state: state))
            checkSession(name, variant)
        }
        await world.emit(.pageClosed(machineId: "m1", sessionId: "s3", pageId: "docs", end: .takenBack))
        checkSession("page-session-gone", variant)
        let refusal = PageSessionState.failed(reason: "the machine did not answer in time")
        await world.emit(.pageSession(machineId: "m1", sessionId: "s3", state: refusal))
        checkSession("page-session-failed", variant)
    }

    private func checkSession(_ name: String, _ variant: ScreenVariant) {
        let actions = SessionActions(
            close: ScreenSnapshot.ignore,
            open: { _ in ScreenSnapshot.ignore() },
            openInNewWindow: nil
        )
        let screen = NavigationStack {
            PageSessionView(graph: world.graph, key: Self.docs, actions: actions)
        }
        ScreenSnapshot.check(screen, named: name, variant: variant)
    }
}
