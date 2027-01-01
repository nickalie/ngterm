import Foundation
import NgtermCore
import NgtermCoreFakes
import Testing

@testable import NgtermFeatures

/// A page that shows the text of an HTML file and loads itself, in a real web view over the fake core.
@MainActor
@Suite("a page of an HTML file's text", .serialized)
internal struct PageTextTests {
    private static let address = "ngterm-text://page-1/"
    private static let policy = "sandbox allow-forms allow-scripts"
    private static let old = "old"
    private static let new = "new"

    private let core = FakeMobileCore(hosts: MemoryHostKeyPins())

    private func browser(javascript: Bool = false, policy: String = Self.policy) -> PageBrowser {
        let text = PageText(address: Self.address, policy: policy)
        let setup = fakePageSetup(javascript: javascript, text: text)
        core.emit(.pageOpened(page: fakePage(), setup: setup))
        return PageBrowser(
            page: fakePage(),
            setup: setup,
            core: core,
            offer: { address in Issue.record("offered \(address)") },
            close: { Issue.record("the page asked to close") }
        )
    }

    // the file on the machine has `title` now, and `body` in it
    private func write(_ title: String, _ body: String = "") {
        let html = "<!doctype html><title>\(title)</title><p>\(title)</p>\(body)"
        let file = PageFile(mimeType: "text/html; charset=utf-8", bytes: Data(html.utf8))
        for query in ["", "?a=b"] {
            core.pageFiles[Self.address + query] = file
        }
    }

    private func title() -> String? {
        core.openPages["page-1"]?.title
    }

    private func count(of report: PageReport) -> Int {
        core.calls.filter { $0.method == "pageReport" && $0.args.last as? PageReport == report }.count
    }

    private func opened(_ browser: PageBrowser) async {
        browser.perform(.load(address: Self.address))
        await Wait.until { title() == Self.old && count(of: .finished) == 1 }
    }

    @Test(
        "a page that loads itself shows its file as it is now",
        arguments: [
            "location.reload()",
            "location.href = location.href",
            "document.querySelector('a').click()",
            "document.querySelector('#get').submit()",
            "document.querySelector('#post').submit()",
        ]
    )
    internal func loadsItself(way: String) async {
        write(
            Self.old,
            """
            <a href="">again</a>
            <form id="get"><input name="a" value="b"></form>
            <form id="post" method="post"><input name="a" value="b"></form>
            """
        )
        let browser = browser()
        defer { browser.close() }
        await opened(browser)
        write(Self.new)
        browser.perform(.run(call: 1, script: way))
        await Wait.until { title() == Self.new }
    }

    @Test("a page that refreshes itself shows its file as it is now")
    internal func refreshes() async {
        write(Self.old, "<meta http-equiv='refresh' content='1'>")
        let browser = browser()
        defer { browser.close() }
        await opened(browser)
        write(Self.new)
        await Wait.until { title() == Self.new }
    }

    @Test("a page whose file is gone stays, says why, and Retry of its link asks for the file again")
    internal func fileIsGone() async {
        write(Self.old, "<a href=''>again</a>")
        let browser = browser()
        defer { browser.close() }
        await opened(browser)
        core.pageFiles = [:]
        browser.perform(.run(call: 1, script: "document.querySelector('a').click()"))
        await Wait.until { count(of: .failed(reason: FakeMobileCore.noSuchFile)) == 1 }
        #expect(title() == Self.old)
        write(Self.new)
        #expect(browser.retry())
        await Wait.until { title() == Self.new }
    }

    @Test("the text has the core's policy, which leaves the page no origin and no store", arguments: [true, false])
    internal func hasNoOrigin(isLimited: Bool) async {
        let finds = """
            <script>
            let store = 'none';
            try { localStorage.setItem('a', 'b'); store = 'kept'; } catch {}
            document.title = (origin === 'null' ? 'no origin' : 'an origin') + ', ' + store;
            </script>
            """
        write(Self.old, finds)
        let browser = browser(javascript: true, policy: isLimited ? Self.policy : "")
        defer { browser.close() }
        browser.perform(.load(address: Self.address))
        await Wait.until { count(of: .finished) == 1 }
        // without the policy the address alone gives the page both
        await Wait.until { title() == (isLimited ? "no origin, none" : "an origin, kept") }
    }
}
