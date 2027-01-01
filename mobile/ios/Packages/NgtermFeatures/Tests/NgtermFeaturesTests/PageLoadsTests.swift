import Foundation
import NgtermCore
import NgtermCoreFakes
import NgtermDesign
import Testing
import UIKit
import WebKit

@testable import NgtermFeatures

/// What the loads of a page leave behind, in a real web view over the fake core: the ground under its document.
@MainActor
@Suite("the loads of a page's web view", .serialized)
internal struct PageLoadsTests {
    // the ground of `fakePage`
    private static let dark: RGB = "#1b2226"
    private static let light: RGB = "#f6f8f8"
    private static let first = "first.html"
    private static let second = "second.html"

    private let core = FakeMobileCore(hosts: MemoryHostKeyPins())

    private static func address(_ name: String) -> String {
        "ngterm-page://page-1/\(name)"
    }

    // the core's theme for the ground `ground`, as it gives it to a page of a file
    private static func theme(_ ground: RGB) -> PageScript {
        let source = """
            (() => {
                const style = document.createElement('style');
                style.textContent = ':where(html) { color-scheme: \(ground == dark ? "dark" : "light"); ' +
                    '--ngterm-background: \(ground); }';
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

    private func themed(javascript: Bool = false) -> PageBrowser {
        browser(fakePageSetup(javascript: javascript, scripts: [Self.theme(Self.dark)]))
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
    private func wearLight(_ browser: PageBrowser) {
        browser.perform(.install(scripts: [Self.theme(Self.light)]))
        browser.wear(Self.light)
        browser.perform(.reload)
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

    @Test("a document that a step brings back has the ground of its own colors")
    internal func stepBack() async throws {
        serve(Self.first)
        serve(Self.second)
        let browser = themed()
        defer { browser.close() }
        let web = try web(browser)
        await load(Self.first, in: browser)
        await load(Self.second, in: browser)
        await run(until: .finished) { wearLight(browser) }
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
        // a window of the test's own (UIView's initializer runs UIWindow's, which has no scene here)
        let made = (UIWindow.self as UIView.Type).init(frame: CGRect(origin: .zero, size: ScreenVariant.size))
        let window = try #require(made as? UIWindow)
        window.addSubview(browser.view)
        window.isHidden = false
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
}
