import NgtermCore
import NgtermCoreFakes
import NgtermDesign
import Testing

@testable import NgtermFeatures

/// The pages a machine opens over a session and its panes: where each shows, what the bar does, and how one goes.
@MainActor
@Suite("the pages")
internal struct PagesTests {
    private let world = SessionWorld()

    private var pages: Pages {
        world.graph.pages
    }

    private func open(_ page: RemotePage) async {
        await world.emit(.pageOpened(page: page, setup: fakePageSetup()))
    }

    private func browser(_ pageId: String) throws -> FakeBrowser {
        try #require(world.test.browsers.made[pageId])
    }

    @Test("the app tells its core that it shows pages as it starts")
    internal func shown() {
        defer { world.remove() }
        world.graph.start()
        #expect(world.core.calls.contains(FakeCall("showPages", [true])))
    }

    @Test("a page covers its session, or its one pane, and the newest is on top")
    internal func covers() async throws {
        defer { world.remove() }
        try await world.attach()
        await open(fakePage(id: "whole"))
        await open(fakePage(id: "pane", paneId: "P1"))
        #expect(pages.page(over: SessionWorld.key)?.id == "whole")
        #expect(pages.page(over: SessionWorld.pane("P1"))?.id == "pane")
        #expect(pages.page(over: SessionWorld.pane("P2")) == nil)
        await open(fakePage(id: "newer"))
        #expect(pages.page(over: SessionWorld.key)?.id == "newer")
        #expect(pages.page(over: SessionKey(machineId: "m1", sessionId: "s2")) == nil)
    }

    @Test("a hidden page leaves its place, keeps its web view, and shows again")
    internal func hidden() async throws {
        defer { world.remove() }
        try await world.attach()
        await open(fakePage())
        let page = try #require(pages.page(over: SessionWorld.key))
        pages.hide(page, true)
        await world.test.settled()
        #expect(pages.page(over: SessionWorld.key) == nil)
        #expect(pages.hidden(of: SessionWorld.key).map(\.id) == ["page-1"])
        #expect(try !browser("page-1").isClosed)
        pages.hide(page, false)
        await world.test.settled()
        #expect(pages.page(over: SessionWorld.key)?.id == "page-1")
        #expect(pages.hidden(of: SessionWorld.key).isEmpty)
    }

    @Test("the bar's buttons reach the page's web view through the core")
    internal func navigation() async throws {
        defer { world.remove() }
        try await world.attach()
        var page = fakePage(load: .loaded)
        page.navigation = true
        page.canGoBack = true
        page.canGoForward = true
        await open(page)
        let shown = try #require(pages.page(over: SessionWorld.key))
        pages.navigate(shown, forward: false)
        pages.navigate(shown, forward: true)
        pages.reload(shown)
        pages.search(shown)
        await world.test.settled()
        #expect(try browser("page-1").commands == [.back, .forward, .reload])
        #expect(world.core.calls.contains(FakeCall("searchPage", ["page-1"])))
    }

    @Test("Retry asks for the address that the page did not get, and loads the page again when there is none")
    internal func retries() async throws {
        defer { world.remove() }
        try await world.attach()
        await open(fakePage(load: .failed(reason: "no such file")))
        let shown = try #require(pages.page(over: SessionWorld.key))
        let browser = try browser("page-1")
        let retry = PageCover(shown: shown, pages: pages).retry
        browser.hasRefused = true
        retry.perform()
        await world.test.settled()
        #expect(browser.retries == 1)
        #expect(browser.commands.isEmpty)
        browser.hasRefused = false
        retry.perform()
        await world.test.settled()
        #expect(browser.commands == [.reload])
    }

    @Test("a page closed here is closed on its machine, and its web view ends")
    internal func closed() async throws {
        defer { world.remove() }
        try await world.attach()
        await open(fakePage())
        pages.close(try #require(pages.page(over: SessionWorld.key)))
        await world.test.settled()
        #expect(world.core.calls.contains(FakeCall("closePage", ["page-1"])))
        #expect(pages.pages.isEmpty)
        #expect(try browser("page-1").isClosed)
    }

    @Test("a page that closes itself goes as with the bar's Close")
    internal func closedItself() async throws {
        defer { world.remove() }
        try await world.attach()
        await open(fakePage())
        try browser("page-1").closeItself()
        await world.test.settled()
        #expect(world.core.calls.contains(FakeCall("closePage", ["page-1"])))
        #expect(pages.pages.isEmpty)
    }

    @Test(
        "a page its machine takes back goes, and so does one whose connection was lost",
        arguments: [PageEnd.takenBack, .lost]
    )
    internal func taken(end: PageEnd) async throws {
        defer { world.remove() }
        try await world.attach()
        await open(fakePage())
        await world.emit(.pageClosed(machineId: "m1", sessionId: "s1", pageId: "page-1", end: end))
        #expect(pages.pages.isEmpty)
        #expect(try browser("page-1").isClosed)
        // the session under it stays
        #expect(world.test.connections.attached["m1"] == ["s1"])
    }

    @Test("a detach closes the pages over the session")
    internal func detached() async throws {
        defer { world.remove() }
        try await world.attach()
        await open(fakePage())
        world.test.connections.detach(machineId: "m1", sessionId: "s1")
        await world.test.settled()
        #expect(pages.pages.isEmpty)
        #expect(try browser("page-1").isClosed)
    }

    @Test("an address the page may not open itself is offered, and nothing opens by itself")
    internal func offered() async throws {
        defer { world.remove() }
        try await world.attach()
        await open(fakePage())
        try browser("page-1").offer("https://example.com/")
        #expect(pages.page(over: SessionWorld.key)?.offer == "https://example.com/")
    }

    @Test("the pages take the terminals' colors, once for each change")
    internal func colors() {
        defer { world.remove() }
        pages.wear(.copper)
        pages.wear(.copper)
        pages.wear(.drafting)
        let themes = world.core.calls.filter { $0.method == "setPageTheme" }.compactMap { $0.args.first as? PageTheme }
        #expect(themes.map(\.background) == ["#1b2226", "#f6f8f8"])
        #expect(themes.map(\.dark) == [true, false])
        #expect(themes.first?.palette.count == TerminalPalette.ansiCount)
    }
}
