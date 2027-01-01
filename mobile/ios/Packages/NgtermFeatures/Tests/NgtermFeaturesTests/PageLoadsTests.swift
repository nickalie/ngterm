import Foundation
import NgtermCore
import NgtermCoreFakes
import NgtermDesign
import Testing
import UIKit
import WebKit

@testable import NgtermFeatures

/// What the loads of a page leave behind, in a real web view over the fake core: the ground under its document, and
/// what Retry asks for after the machine refused a file.
@MainActor
@Suite("the loads of a page's web view", .serialized)
internal struct PageLoadsTests {
    // the ground of `fakePage`
    private static let dark: RGB = "#1b2226"
    private static let light: RGB = "#f6f8f8"
    private static let first = "first.html"
    private static let second = "second.html"
    // the time that a word of a load which must say nothing gets to arrive
    private static let pauseMilliseconds = 200

    private let core = FakeMobileCore(hosts: MemoryHostKeyPins())

    private static func address(_ name: String) -> String {
        "ngterm-page://page-1/\(name)"
    }

    // the core's theme for the ground `ground`, as it gives it to a page of a file that `app` opened
    private static func theme(_ ground: RGB, app: String = "ngterm") -> PageScript {
        let source = """
            (() => {
                const style = document.createElement('style');
                style.textContent = ':where(html) { color-scheme: \(ground == dark ? "dark" : "light"); ' +
                    '--\(app)-background: \(ground); }';
                document.documentElement.prepend(style);
            })();
            """
        return PageScript(source: source, world: "ngterm-theme", atEnd: false, allFrames: false)
    }

    private func browser(_ setup: PageSetup) -> PageBrowser {
        core.emit(.pageOpened(page: fakePage(), setup: setup))
        return PageBrowser(
            page: fakePage(),
            setup: setup,
            core: core,
            offer: { address in Issue.record("offered \(address)") },
            close: { Issue.record("the page asked to close") }
        )
    }

    private func themed(javascript: Bool = false, app: String = "ngterm") -> PageBrowser {
        browser(fakePageSetup(javascript: javascript, scripts: [Self.theme(Self.dark, app: app)]))
    }

    private func web(_ browser: PageBrowser) throws -> WKWebView {
        try #require(browser.view as? WKWebView)
    }

    // the machine has a file at `name`, whose title is its name, with `body` in it
    private func serve(_ name: String, _ body: String = "") {
        let html = "<!doctype html><title>\(name)</title><p>\(name)</p>\(body)"
        core.pageFiles[Self.address(name)] = PageFile(mimeType: "text/html", bytes: Data(html.utf8))
    }

    private func refuse(_ name: String) {
        core.pageFiles[Self.address(name)] = nil
    }

    private func count(of report: PageReport) -> Int {
        core.calls.filter { $0.method == "pageReport" && $0.args.last as? PageReport == report }.count
    }

    private func reads(of name: String) -> Int {
        core.calls.filter { $0.method == "pageResource" && $0.args.last as? String == Self.address(name) }.count
    }

    private func title() -> String? {
        core.openPages["page-1"]?.title
    }

    // does `step`, and waits until the load that it starts has ended with `report`
    private func run(until report: PageReport, _ step: () -> Void) async {
        let before = count(of: report)
        step()
        await Wait.until { count(of: report) > before }
    }

    private func runRefused(_ step: () -> Void) async {
        await run(until: .failed(reason: FakeMobileCore.noSuchFile), step)
    }

    private func load(_ name: String, in browser: PageBrowser) async {
        await run(until: .finished) {
            browser.perform(.load(address: Self.address(name)))
        }
        await Wait.until { title() == name }
    }

    // what `browser` shows gets the light colors, as the core hands them over, and the core loads the page again
    private func wearLight(_ browser: PageBrowser, app: String = "ngterm") {
        browser.perform(.install(scripts: [Self.theme(Self.light, app: app)]))
        browser.wear(Self.light)
        browser.perform(.reload)
    }

    // a window of the test's own (UIView's initializer runs UIWindow's, which has no scene here)
    private func window(over view: UIView) throws -> UIWindow {
        let made = (UIWindow.self as UIView.Type).init(frame: CGRect(origin: .zero, size: ScreenVariant.size))
        let window = try #require(made as? UIWindow)
        window.addSubview(view)
        window.isHidden = false
        return window
    }

    private func has(_ ground: RGB, _ web: WKWebView) -> Bool {
        web.backgroundColor == ground.uiColor
            && web.overrideUserInterfaceStyle == (ground == Self.dark ? .dark : .light)
    }

    @Test("a document stays on its ground when the machine refuses the load for new colors, and the next one gets them")
    internal func refusedColors() async throws {
        serve(Self.first)
        let browser = themed()
        defer { browser.close() }
        let web = try web(browser)
        await load(Self.first, in: browser)
        #expect(has(Self.dark, web))
        refuse(Self.first)
        await runRefused { wearLight(browser) }
        #expect(has(Self.dark, web))
        serve(Self.first)
        await run(until: .finished) { browser.perform(.reload) }
        #expect(has(Self.light, web))
    }

    @Test("a page with no document takes a new ground at once, and so does one with colors of its own")
    internal func groundAtOnce() async throws {
        serve(Self.first)
        let page = themed()
        defer { page.close() }
        let web = try web(page)
        page.wear(Self.light)
        #expect(has(Self.light, web))
        await load(Self.first, in: page)
        page.wear(Self.dark)
        #expect(has(Self.light, web))
        web.navigationDelegate?.webViewWebContentProcessDidTerminate?(web)
        #expect(has(Self.dark, web))

        let own = browser(fakePageSetup())
        defer { own.close() }
        await load(Self.first, in: own)
        own.wear(Self.light)
        let ownWeb = try self.web(own)
        #expect(has(Self.light, ownWeb))
    }

    @Test("a document that a step brings back has the ground of its own colors", arguments: ["ngterm", "agterm"])
    internal func stepBack(app: String) async throws {
        serve(Self.first)
        serve(Self.second)
        let browser = themed(app: app)
        defer { browser.close() }
        let web = try web(browser)
        await load(Self.first, in: browser)
        await load(Self.second, in: browser)
        await run(until: .finished) { wearLight(browser, app: app) }
        #expect(has(Self.light, web))
        browser.perform(.back)
        await Wait.until { title() == Self.first }
        let script = "return getComputedStyle(document.documentElement).colorScheme"
        let scheme = try await web.callAsyncJavaScript(script, contentWorld: .defaultClient) as? String
        await Wait.until { has(scheme == "dark" ? Self.dark : Self.light, web) }
    }

    @Test("a script that asks for light or dark as the page starts hears the new colors", arguments: [true, false])
    internal func scripts(isReload: Bool) async throws {
        let query = "matchMedia('(prefers-color-scheme: dark)')"
        let asks = "<script>document.title = \(query).matches ? 'dark' : 'light'</script>"
        serve(Self.first, asks)
        let browser = themed(javascript: true)
        defer { browser.close() }
        let window = try window(over: browser.view)
        defer { window.isHidden = true }
        browser.perform(.load(address: Self.address(Self.first)))
        await Wait.until { title() == "dark" }
        if isReload {
            wearLight(browser)
        } else {
            browser.perform(.install(scripts: [Self.theme(Self.light)]))
            browser.wear(Self.light)
            browser.perform(.show(html: "<!doctype html><title>shown</title>\(asks)"))
        }
        await Wait.until { title() == "light" }
    }

    @Test("HTML that takes the place of a load under way gets the new ground with one change")
    internal func shownOverLoad() async throws {
        serve(Self.first)
        let browser = themed()
        defer { browser.close() }
        let window = try window(over: browser.view)
        defer { window.isHidden = true }
        let web = try web(browser)
        await load(Self.first, in: browser)
        let read = core.hold("pageResource")
        defer { read.open(with: ()) }
        browser.perform(.load(address: Self.address(Self.second)))
        await Wait.until { reads(of: Self.second) == 1 }
        var styles: [UIUserInterfaceStyle] = []
        web.registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (web: WKWebView, _: UITraitCollection) in
            styles.append(web.traitCollection.userInterfaceStyle)
        }
        browser.perform(.install(scripts: [Self.theme(Self.light)]))
        browser.wear(Self.light)
        #expect(has(Self.dark, web))
        await run(until: .finished) { browser.perform(.show(html: "<!doctype html><title>shown</title>")) }
        #expect(has(Self.light, web))
        #expect(styles == [.light])
    }

    @Test("Retry asks for the refused file of a link again, until it comes")
    internal func refusedLink() async {
        serve(Self.first, "<a href='\(Self.second)'>on</a>")
        let browser = browser(fakePageSetup())
        defer { browser.close() }
        await load(Self.first, in: browser)
        #expect(!browser.retry())
        await runRefused { browser.perform(.run(call: 1, script: "document.querySelector('a').click()")) }
        await runRefused { #expect(browser.retry()) }
        #expect(reads(of: Self.second) == 2)
        serve(Self.second)
        await run(until: .finished) { #expect(browser.retry()) }
        await Wait.until { title() == Self.second }
        #expect(!browser.retry())
        #expect(reads(of: Self.first) == 1)
    }

    @Test("Retry does not send a refused POST form again, and leaves the page that shows to the core")
    internal func refusedForm() async {
        serve(Self.first, "<form method='post' action='\(Self.second)'></form>")
        let browser = browser(fakePageSetup())
        defer { browser.close() }
        await load(Self.first, in: browser)
        await runRefused { browser.perform(.run(call: 1, script: "document.querySelector('form').submit()")) }
        #expect(!browser.retry())
        #expect(reads(of: Self.second) == 1)
    }

    @Test("Retry of a refused step goes that step, and the documents after it stay")
    internal func refusedStep() async {
        // WebKit keeps the newest documents whole, and a step to one of those reads no file
        let names = [Self.first, Self.second, "third.html", "fourth.html", "fifth.html"]
        let browser = browser(fakePageSetup())
        defer { browser.close() }
        for name in names {
            serve(name)
            await load(name, in: browser)
        }
        refuse(Self.first)
        await runRefused { browser.perform(.run(call: 1, script: "history.go(-4)")) }
        await runRefused { #expect(browser.retry()) }
        #expect(reads(of: Self.first) == 3)
        serve(Self.first)
        await run(until: .finished) { #expect(browser.retry()) }
        await Wait.until { title() == Self.first }
        await Wait.until {
            let page = core.openPages["page-1"]
            return page?.canGoBack == false && page?.canGoForward == true
        }
    }

    @Test("Retry asks again for the page that the core wanted in the place of the one that shows")
    internal func refusedLoad() async {
        serve(Self.first)
        let browser = browser(fakePageSetup())
        defer { browser.close() }
        await load(Self.first, in: browser)
        await runRefused { browser.perform(.load(address: Self.address(Self.second))) }
        serve(Self.second)
        await run(until: .finished) { #expect(browser.retry()) }
        await Wait.until { title() == Self.second }
    }

    @Test("Retry leaves a first load and a reload to the core, and another load ends what was refused before")
    internal func retryOfTheCore() async {
        let browser = browser(fakePageSetup())
        defer { browser.close() }
        await runRefused { browser.perform(.load(address: Self.address(Self.first))) }
        #expect(!browser.retry())
        serve(Self.first)
        await load(Self.first, in: browser)
        await runRefused { browser.perform(.load(address: Self.address(Self.second))) }
        refuse(Self.first)
        await runRefused { browser.perform(.reload) }
        #expect(!browser.retry())
    }

    @Test("Retry leaves a PDF page to the core, whose address for it answers once")
    internal func retryOfPdf() async {
        let bounds = CGRect(origin: .zero, size: ScreenVariant.size)
        let pdf = UIGraphicsPDFRenderer(bounds: bounds).pdfData { $0.beginPage() }
        core.pageFiles[Self.address("pdf/1")] = PageFile(mimeType: "application/pdf", bytes: pdf)
        let browser = browser(fakePageSetup())
        defer { browser.close() }
        await run(until: .committed) { browser.perform(.load(address: Self.address("pdf/1"))) }
        await runRefused { browser.perform(.load(address: Self.address("pdf/2"))) }
        #expect(!browser.retry())
    }

    @Test("a page that is asked for again while it loads takes nothing from the load before")
    internal func replacedLoad() async throws {
        let browser = browser(fakePageSetup())
        defer { browser.close() }
        serve(Self.second)
        await load(Self.second, in: browser)
        let finished = count(of: .finished)
        let before = core.hold("pageResource")
        browser.perform(.load(address: Self.address(Self.first)))
        await Wait.until { reads(of: Self.first) == 1 }
        let last = core.hold("pageResource")
        browser.perform(.load(address: Self.address(Self.first)))
        await Wait.until { reads(of: Self.first) == 2 }
        // the first read is refused now, and its load is gone
        before.open(with: ())
        try await Task.sleep(for: .milliseconds(Self.pauseMilliseconds))
        #expect(count(of: .finished) == finished)
        #expect(count(of: .failed(reason: FakeMobileCore.noSuchFile)) == 0)
        #expect(!browser.retry())
        serve(Self.first)
        await run(until: .finished) { last.open(with: ()) }
        await Wait.until { title() == Self.first }
        #expect(count(of: .failed(reason: FakeMobileCore.noSuchFile)) == 0)
    }
}
