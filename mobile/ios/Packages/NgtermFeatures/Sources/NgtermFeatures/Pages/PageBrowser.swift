import NgtermCore
import NgtermDesign
import UIKit
import WebKit

/// A page's web view, made with the core's ``PageSetup`` alone.
///
/// Its browser store is new, in memory, and its own, so no page finds what another left. The core decides each
/// navigation (``PageNavigator``), and what else a page may ask for is refused (``PageRefusals``).
///
/// The commands wait until the cookie and the content rules are in place. A page whose rules cannot be made loads
/// nothing, and its next command tries them again. Nothing here writes to the log.
@MainActor
internal final class PageBrowser: PageBrowsing {
    private static let rulesName = "ngterm-page"

    private let page: String
    private let setup: PageSetup
    private let core: any PageCoreClient
    private let offer: @MainActor (String) -> Void
    private let web: WKWebView
    private let rendererWorld: WKContentWorld
    // the web view holds its delegates weakly
    private let navigator: PageNavigator
    private let loads: PageLoads
    private let refusals: PageRefusals
    // whether the cookie and the content rules are in place, and the commands that came before
    private var isReady = false
    private var waiting: [PageCommand] = []
    private var preparing: Task<Void, Never>?
    private var isClosed = false
    private var watching: [NSKeyValueObservation] = []

    internal var view: UIView {
        web
    }

    /// The web view of `page`, made with `setup`, reporting to `core`; it hands `offer` each address that the user may
    /// open in the browser, and runs `close` when the page wants to close.
    internal init(
        page: RemotePage,
        setup: PageSetup,
        core: any PageCoreClient,
        offer: @escaping @MainActor (String) -> Void,
        close: @escaping @MainActor () -> Void
    ) {
        self.page = page.id
        self.setup = setup
        self.core = core
        self.offer = offer
        rendererWorld = .world(name: setup.rendererWorld)
        let background = RGB(parsing: page.background) ?? .black
        loads = PageLoads(setup: setup, background: background)
        navigator = PageNavigator(page: page.id, core: core, loads: loads, offer: offer)
        refusals = PageRefusals(close: close)
        web = WKWebView(frame: .zero, configuration: Self.configuration(page: page.id, setup: setup, core: core))
        web.navigationDelegate = navigator
        web.uiDelegate = refusals
        web.allowsLinkPreview = false
        web.allowsBackForwardNavigationGestures = false
        web.isOpaque = false
        web.accessibilityIdentifier = "page-content"
        wear(background)
        watch()
        startPreparing()
    }

    private static func configuration(
        page: String,
        setup: PageSetup,
        core: any PageCoreClient
    ) -> WKWebViewConfiguration {
        let made = WKWebViewConfiguration()
        made.websiteDataStore = .nonPersistent()
        made.defaultWebpagePreferences.allowsContentJavaScript = setup.javascript
        made.preferences.javaScriptCanOpenWindowsAutomatically = false
        made.preferences.isElementFullscreenEnabled = false
        made.mediaTypesRequiringUserActionForPlayback = .all
        made.allowsInlineMediaPlayback = true
        made.dataDetectorTypes = []
        made.setURLSchemeHandler(PageFiles(page: page, core: core, policy: nil), forURLScheme: setup.scheme)
        if let text = setup.text, let scheme = URL(string: text.address)?.scheme {
            made.setURLSchemeHandler(PageFiles(page: page, core: core, policy: text.policy), forURLScheme: scheme)
        }
        let controller = made.userContentController
        for handler in setup.handlers {
            let world = WKContentWorld.world(name: handler.world)
            if handler.replies {
                let requests = PageRequests(page: page, core: core)
                controller.addScriptMessageHandler(requests, contentWorld: world, name: handler.name)
            } else {
                controller.add(PagePosts(page: page, core: core), contentWorld: world, name: handler.name)
            }
        }
        install(setup.scripts, in: controller)
        return made
    }

    private static func install(_ scripts: [PageScript], in controller: WKUserContentController) {
        controller.removeAllUserScripts()
        for script in scripts {
            controller.addUserScript(
                WKUserScript(
                    source: script.source,
                    injectionTime: script.atEnd ? .atDocumentEnd : .atDocumentStart,
                    forMainFrameOnly: !script.allFrames,
                    in: script.world.map { .world(name: $0) } ?? .page
                )
            )
        }
    }

    // no SameSite policy: a page that comes back from another site, as after a sign-in, needs the cookie too
    private static func cookie(_ cookie: PageCookie) -> HTTPCookie? {
        HTTPCookie(properties: [
            .domain: cookie.host,
            .path: "/",
            .name: cookie.name,
            .value: cookie.value,
            HTTPCookiePropertyKey("HttpOnly"): "TRUE",
        ])
    }

    private static func isInstall(_ command: PageCommand) -> Bool {
        if case .install = command {
            return true
        }
        return false
    }

    internal func perform(_ command: PageCommand) {
        guard !isClosed else {
            return
        }
        guard isReady else {
            waiting.append(command)
            if preparing == nil {
                startPreparing()
            }
            return
        }
        switch command {
        case .load(let address):
            guard let url = URL(string: address) else {
                report(.failed(reason: String(localized: "this device cannot read the page's address")))
                return
            }
            loads.opens(url)
            web.load(URLRequest(url: url))

        case .show(let html):
            loads.shows(web.loadHTMLString(html, baseURL: nil))

        case .reload:
            web.reload()

        case .back:
            web.goBack()

        case .forward:
            web.goForward()

        case .run(let call, let script):
            run(script, call: call)

        case .install(let scripts):
            Self.install(scripts, in: web.configuration.userContentController)

        case .offer(let address):
            offer(address)
        }
    }

    internal func wear(_ background: RGB) {
        loads.wear(background, in: web)
    }

    internal func retry() -> Bool {
        !isClosed && navigator.retry(in: web)
    }

    internal func close() {
        isClosed = true
        preparing?.cancel()
        waiting = []
        watching = []
        web.navigationDelegate = nil
        web.uiDelegate = nil
        web.stopLoading()
        let controller = web.configuration.userContentController
        controller.removeAllScriptMessageHandlers()
        controller.removeAllUserScripts()
        controller.removeAllContentRuleLists()
        web.removeFromSuperview()
        let store = web.configuration.websiteDataStore
        Task {
            await store.removeData(ofTypes: WKWebsiteDataStore.allWebsiteDataTypes(), modifiedSince: .distantPast)
        }
    }

    private func startPreparing() {
        preparing = Task { [weak self] in
            await self?.prepare()
        }
    }

    // puts the cookie and the content rules in place, then does the commands that waited
    private func prepare() async {
        if let cookie = setup.cookie.flatMap(Self.cookie) {
            await web.configuration.websiteDataStore.httpCookieStore.setCookie(cookie)
        }
        if let rules = setup.contentRules {
            let made = try? await WKContentRuleListStore.default().compileContentRuleList(
                forIdentifier: Self.rulesName,
                encodedContentRuleList: rules
            )
            guard !isClosed else {
                return
            }
            guard let made else {
                // without its rules the page could reach what it must not: it loads nothing
                preparing = nil
                waiting.removeAll { !Self.isInstall($0) }
                report(.failed(reason: String(localized: "this device cannot limit what the page may reach")))
                return
            }
            web.configuration.userContentController.add(made)
        }
        guard !isClosed else {
            return
        }
        isReady = true
        for command in waiting {
            perform(command)
        }
        waiting = []
    }

    private func watch() {
        let tell: @Sendable () -> Void = { [weak self] in
            // WebKit changes these on the main thread
            MainActor.assumeIsolated {
                self?.tellShown()
            }
        }
        watching = [
            web.observe(\.url) { _, _ in tell() },
            web.observe(\.title) { _, _ in tell() },
            web.observe(\.canGoBack) { _, _ in tell() },
            web.observe(\.canGoForward) { _, _ in tell() },
        ]
    }

    private func tellShown() {
        report(
            .shown(
                address: web.url?.absoluteString,
                title: web.title,
                canGoBack: web.canGoBack,
                canGoForward: web.canGoForward
            )
        )
    }

    private func report(_ report: PageReport) {
        // a core that has stopped hears nothing
        try? core.pageReport(pageId: page, report: report)
    }

    private func run(_ script: String, call: UInt64) {
        Task {
            let value = try? await web.callAsyncJavaScript("return \(script);", contentWorld: rendererWorld)
            report(.answer(call: call, value: value as? String))
        }
    }

    deinit {
        // the store closes it as its page goes
    }
}
