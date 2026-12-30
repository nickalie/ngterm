import NgtermCore
import Testing

/// The facade's calls about pages reaching the linked Rust core, which holds none: each is taken, and what a page asks
/// for is refused.
@Suite("the live core's page calls", .timeLimit(.minutes(1)))
internal struct LivePageCallsTests {
    private static let page = "no-page"
    private static let notShown = PageError.Refused(reason: "page not shown")

    @Test("the calls about a page the core doesn't hold are taken")
    internal func callsAboutNoPageAreTaken() throws {
        let core = try LiveMobileCore(vault: StubVault(), hosts: MemoryHostKeys())
        try core.showPages(true)
        try core.setPageTheme(PageTheme(background: "#1b2226", foreground: "#e3e8ea", dark: true, palette: []))
        try core.hidePage(pageId: Self.page, hidden: true)
        try core.reloadPage(pageId: Self.page)
        try core.navigatePage(pageId: Self.page, forward: true)
        try core.searchPage(pageId: Self.page)
        try core.pageReport(pageId: Self.page, report: .finished)
        try core.closePage(pageId: Self.page)
        try core.closePageSession(machineId: "m1", sessionId: "s1")
    }

    @Test("a page the core doesn't hold reads no file, calls no command and goes nowhere")
    internal func aClosedPageGetsNothing() async throws {
        let core = try LiveMobileCore(vault: StubVault(), hosts: MemoryHostKeys())
        await #expect(throws: Self.notShown) {
            _ = try await core.pageResource(pageId: Self.page, address: "ngterm-page://no-page/index.html")
        }
        await #expect(throws: Self.notShown) {
            _ = try await core.pageRequest(pageId: Self.page, body: #"{"command":"tree"}"#)
        }
        let answer = await core.pageNavigation(
            pageId: Self.page,
            address: "https://example.com/",
            target: .mainFrame,
            clicked: true
        )
        #expect(answer == .refuse)
    }

    @Test("a page session of a machine that isn't connected waits for the machine as opening")
    internal func aPageSessionWaitsForTheMachine() async throws {
        let core = try LiveMobileCore(vault: StubVault(), hosts: MemoryHostKeys())
        try core.showPages(true)
        try core.openPageSession(machineId: "m1", sessionId: "s1")
        for await event in core.events {
            guard case .pageSession("m1", "s1", let state) = event else {
                continue
            }
            #expect(state == .opening)
            try core.closePageSession(machineId: "m1", sessionId: "s1")
            return
        }
        Issue.record("the core said nothing of the page session")
    }
}
