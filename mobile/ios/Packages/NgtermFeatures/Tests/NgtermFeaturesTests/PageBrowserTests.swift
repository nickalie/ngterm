import Foundation
import NgtermCore
import NgtermCoreFakes
import Testing
import UIKit
import WebKit

@testable import NgtermFeatures

/// A page's web view over the fake core: a real one, so what it refuses is refused by WebKit.
@MainActor
@Suite("a page's web view", .serialized)
internal struct PageBrowserTests {
    @MainActor
    private final class Offers {
        var addresses: [String] = []
        // how often the page asked to close
        var closes = 0

        deinit {
            // nothing to release
        }
    }

    private static let address = "ngterm-page://page-1/index.html"
    private static let world = "test-world"

    private let core = FakeMobileCore(hosts: MemoryHostKeyPins())
    private let offers = Offers()

    // a post of the bridge's handler from `world`, whose answer becomes the page's title
    private static func call(in world: String?) -> PageScript {
        let source = """
            (async () => {
                const port = window.webkit?.messageHandlers?.bridge;
                if (!port) { document.title = 'no bridge'; return; }
                const answer = await port.postMessage({command: 'tree'});
                document.title = 'answer ' + answer.count;
            })();
            """
        return PageScript(source: source, world: world, atEnd: true, allFrames: false)
    }

    private func file(_ html: String) -> PageFile {
        PageFile(mimeType: "text/html", bytes: Data(html.utf8))
    }

    private func browser(_ setup: PageSetup) -> PageBrowser {
        core.emit(.pageOpened(page: fakePage(), setup: setup))
        return PageBrowser(
            page: fakePage(),
            setup: setup,
            core: core,
            offer: { [offers] address in offers.addresses.append(address) },
            close: { [offers] in offers.closes += 1 }
        )
    }

    private func reports() -> [PageReport] {
        core.calls.filter { $0.method == "pageReport" }.compactMap { $0.args.last as? PageReport }
    }

    private func title() -> String? {
        core.openPages["page-1"]?.title
    }

    private func reads(_ method: String) -> [String] {
        core.calls.filter { $0.method == method }.compactMap { $0.args.dropFirst().first as? String }
    }

    // the page `html` loaded by a web view made with `setup`
    private func loaded(_ html: String, _ setup: PageSetup) async -> PageBrowser {
        core.pageFiles[Self.address] = file(html)
        let browser = browser(setup)
        browser.perform(.load(address: Self.address))
        await Wait.until { reports().contains(.finished) }
        return browser
    }

    @Test("a page loads from its machine through the core, and says what it shows")
    internal func loads() async {
        let browser = await loaded("<title>Guide</title><p>Hello", fakePageSetup())
        defer { browser.close() }
        await Wait.until { title() == "Guide" }
        #expect(reads("pageResource") == [Self.address])
        #expect(reports().contains(.started))
    }

    @Test("a page's own JavaScript runs only when the machine's page may run it", arguments: [false, true])
    internal func javascript(isOn: Bool) async {
        let html = "<title>before</title><script>document.title = 'after'</script>"
        let browser = await loaded(html, fakePageSetup(javascript: isOn))
        defer { browser.close() }
        await Wait.until { title() == (isOn ? "after" : "before") }
    }

    @Test("a request reaches the core from the bridge's own world, and its answer comes back")
    internal func bridge() async {
        core.pageAnswer = #"{"count": 3}"#
        let handler = PageHandler(name: "bridge", world: Self.world, replies: true)
        let setup = fakePageSetup(javascript: true, handlers: [handler], scripts: [Self.call(in: Self.world)])
        let browser = await loaded("<title>Guide</title>", setup)
        defer { browser.close() }
        await Wait.until { title() == "answer 3" }
        #expect(reads("pageRequest") == [#"{"command":"tree"}"#])
    }

    @Test("a page's own scripts find no bridge")
    internal func bridgeIsHidden() async {
        let handler = PageHandler(name: "bridge", world: Self.world, replies: true)
        let setup = fakePageSetup(javascript: true, handlers: [handler], scripts: [Self.call(in: nil)])
        let browser = await loaded("<title>Guide</title>", setup)
        defer { browser.close() }
        await Wait.until { title() == "no bridge" }
        #expect(reads("pageRequest").isEmpty)
    }

    @Test("a frame in the page that calls the bridge is refused")
    internal func bridgeRefusesFrames() async {
        let handler = PageHandler(name: "bridge", world: Self.world, replies: true)
        let source = """
            if (window !== top) {
                window.webkit.messageHandlers.bridge.postMessage({command: 'tree'})
                    .then(() => top.document.title = 'answered', () => top.document.title = 'refused');
            }
            """
        let script = PageScript(source: source, world: Self.world, atEnd: true, allFrames: true)
        core.pageFiles["ngterm-page://page-1/frame.html"] = file("<p>frame")
        let setup = fakePageSetup(javascript: true, handlers: [handler], scripts: [script])
        let browser = await loaded("<title>Guide</title><iframe src='frame.html'></iframe>", setup)
        defer { browser.close() }
        await Wait.until { title() == "refused" }
        #expect(reads("pageRequest").isEmpty)
    }

    @Test("a navigation the core refuses loads nothing, and one it offers goes to the user")
    internal func navigation() async {
        let away = "https://example.com/"
        let refused = "ngterm-page://page-1/refused.html"
        core.pageNavigations = [away: .offer(address: away), refused: .refuse]
        core.pageFiles[refused] = file("<title>Refused</title>")
        let browser = await loaded("<title>Guide</title>", fakePageSetup())
        defer { browser.close() }
        browser.perform(.run(call: 1, script: "location.href = '\(refused)'"))
        await Wait.until { reads("pageNavigation").contains(refused) }
        browser.perform(.run(call: 2, script: "location.href = '\(away)'"))
        await Wait.until { !offers.addresses.isEmpty }
        #expect(offers.addresses == [away])
        #expect(reads("pageResource") == [Self.address])
        #expect((browser.view as? WKWebView)?.url?.absoluteString == Self.address)
    }

    @Test("a file the machine refuses fails the page's load with the machine's words")
    internal func refusedFile() async {
        let browser = browser(fakePageSetup())
        defer { browser.close() }
        browser.perform(.load(address: Self.address))
        await Wait.until { reports().contains(.failed(reason: FakeMobileCore.noSuchFile)) }
    }

    @Test("a page's content rules keep it from what they block")
    internal func rules() async {
        let blocked = "ngterm-page://page-1/blocked.png"
        let kept = "ngterm-page://page-1/kept.png"
        for image in [blocked, kept] {
            core.pageFiles[image] = PageFile(mimeType: "image/png", bytes: Data())
        }
        // the first three are those the core makes for a page with a forward: WebKit must take their filters
        let host = #"([^/?#]*@)?127\\.0\\.0\\.1"#
        let filters = [
            (#"^[^:]+://\#(host)[:/]"#, "block"),
            (#"^http://\#(host):41000/"#, "ignore-previous-rules"),
            (#"^ws://\#(host):41000/"#, "ignore-previous-rules"),
            (#"/blocked\\.png$"#, "block"),
        ]
        let rules = filters.map { filter, action in
            #"{"trigger":{"url-filter":"\#(filter)"},"action":{"type":"\#(action)"}}"#
        }
        let setup = fakePageSetup(contentRules: "[" + rules.joined(separator: ",") + "]")
        let html = "<title>Guide</title><img src='blocked.png'><img src='kept.png'>"
        let browser = await loaded(html, setup)
        defer { browser.close() }
        await Wait.until { reads("pageResource").contains(kept) }
        #expect(!reads("pageResource").contains(blocked))
    }

    @Test("a page's store holds the cookie of its forward, for that host and out of the scripts' sight")
    internal func cookie() async throws {
        let cookie = PageCookie(host: "127.0.0.1", name: "ngterm-page", value: "secret")
        let browser = await loaded("<title>Guide</title>", fakePageSetup(cookie: cookie))
        defer { browser.close() }
        let web = try #require(browser.view as? WKWebView)
        let kept = await web.configuration.websiteDataStore.httpCookieStore.allCookies()
        #expect(kept.map(\.name) == [cookie.name])
        #expect(kept.map(\.value) == [cookie.value])
        #expect(kept.map(\.domain) == [cookie.host])
        #expect(kept.map(\.isHTTPOnly) == [true])
        let limits: [HTTPCookieStringPolicy] = [.sameSiteLax, .sameSiteStrict]
        #expect(!kept.compactMap(\.sameSitePolicy).contains { limits.contains($0) }, "another site can lead back")
    }

    @Test("a page that calls window.close() asks the app to close it")
    internal func closesItself() async {
        let browser = await loaded("<title>Guide</title>", fakePageSetup())
        defer { browser.close() }
        browser.perform(.run(call: 1, script: "window.close()"))
        await Wait.until { offers.closes == 1 }
    }

    @Test("a page whose content rules are no rules loads nothing, and each load tries them again")
    internal func badRules() async {
        core.pageFiles[Self.address] = file("<title>Guide</title>")
        let browser = browser(fakePageSetup(contentRules: "no rules"))
        defer { browser.close() }
        browser.perform(.load(address: Self.address))
        await Wait.until { !reports().isEmpty }
        let failed = PageReport.failed(reason: "this device cannot limit what the page may reach")
        #expect(reports() == [failed])
        browser.perform(.load(address: Self.address))
        await Wait.until { reports().count > 1 }
        #expect(reports() == [failed, failed])
        #expect(reads("pageResource").isEmpty)
    }

    @Test("a script the core runs answers with its text, or with nothing when it fails")
    internal func runs() async {
        let browser = await loaded("<title>Guide</title>", fakePageSetup())
        defer { browser.close() }
        browser.perform(.run(call: 1, script: "JSON.stringify(document.title)"))
        browser.perform(.run(call: 2, script: "nowhere.toBeFound"))
        await Wait.until {
            reports().contains(.answer(call: 1, value: "\"Guide\"")) && reports().contains(.answer(call: 2, value: nil))
        }
    }

    @Test("each page keeps its data to itself, in memory")
    internal func ownStore() {
        let first = browser(fakePageSetup())
        let second = browser(fakePageSetup())
        defer {
            first.close()
            second.close()
        }
        let stores = [first, second].compactMap { ($0.view as? WKWebView)?.configuration.websiteDataStore }
        #expect(stores.map(\.isPersistent) == [false, false])
        #expect(stores.first !== stores.last)
    }

    @Test("a closed page leaves its place and loads nothing more")
    internal func closes() async {
        let place = UIView()
        let closed = await loaded("<title>Guide</title>", fakePageSetup())
        place.addSubview(closed.view)
        closed.close()
        #expect(place.subviews.isEmpty)

        let late = "ngterm-page://page-1/late.html"
        let next = "ngterm-page://page-1/next.html"
        core.pageFiles[late] = file("<title>Late</title>")
        core.pageFiles[next] = file("<title>Next</title>")
        closed.perform(.load(address: late))
        let open = browser(fakePageSetup())
        defer { open.close() }
        open.perform(.load(address: next))
        await Wait.until { title() == "Next" }
        #expect(reads("pageResource") == [Self.address, next])
    }

    @Test("an attachment is a download, whatever its type")
    internal func attachments() throws {
        let url = try #require(URL(string: "http://127.0.0.1/a"))
        for (value, isDownload) in [("attachment; filename=a.txt", true), ("Attachment", true), ("inline", false)] {
            let headers = ["Content-Disposition": value]
            let response = try #require(
                HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: headers)
            )
            #expect(PageNavigator.isDownload(response) == isDownload)
        }
    }

    @Test("a load that was replaced or stopped is no failure")
    internal func errors() {
        #expect(PageNavigator.report(of: URLError(.cancelled)) == .cancelled)
        let stopped = NSError(domain: "WebKitErrorDomain", code: 102, userInfo: [NSLocalizedDescriptionKey: "stopped"])
        #expect(PageNavigator.report(of: stopped) == .interrupted(reason: "stopped"))
        let lost = NSError(domain: NSURLErrorDomain, code: -1_004, userInfo: [NSLocalizedDescriptionKey: "no answer"])
        #expect(PageNavigator.report(of: lost) == .failed(reason: "no answer"))
    }
}
