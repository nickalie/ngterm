import NgtermCore
import NgtermDesign
import UIKit
import WebKit

/// What the loads of a page's main frame leave behind: the ground under the document that shows, and the address that
/// the page asked for and did not get, which **Retry** asks for again.
@MainActor
internal final class PageLoads {
    /// An address that a load asks for.
    internal struct Address {
        internal let url: URL
        /// Whether a step in the page's history leads there.
        internal let isStep: Bool
    }

    private static let pdf = "application/pdf"
    // where the web view loads HTML that it gets with no address
    private static let blank = "about:blank"
    // the core's theme gives a document this property with the name of the app that opened the page
    private static let groundScript = """
        const style = getComputedStyle(document.documentElement);
        const ground = app => style.getPropertyValue(`--${app}-background`).trim();
        return ground('ngterm') || ground('agterm');
        """

    /// The address that failed while a document of the page shows; `nil` after another load, and when the core must
    /// load the page itself again.
    internal private(set) var refused: Address?
    private var ground: PageGround
    private var painted: RGB?
    // the scheme of the addresses that the core answers itself
    private let scheme: String
    // what the core told the web view to load
    private var opened: URL?
    // whether that is a PDF file from the core, which gives each load of one an address that answers once
    private var isPdf = false
    // the load of HTML from the core, until it starts
    private var given: WKNavigation?
    // where the last navigation that may go ahead leads; `nil` for a reload, and for a form sent with POST
    private var allowed: Address?
    // the load on its way, and where it leads
    private var current: WKNavigation?
    private var asked: Address?
    // the load of the document that shows
    private var document: WKNavigation?

    /// The loads of a page made with `setup`, on `background` at first.
    internal init(setup: PageSetup, background: RGB) {
        ground = PageGround(background, isThemed: setup.scripts.contains { $0.source.contains("color-scheme:") })
        scheme = setup.scheme
    }

    /// Draws `background` in `web` as soon as its document may have it (``PageGround``).
    internal func wear(_ background: RGB, in web: WKWebView) {
        ground.wear(background)
        paint(web)
    }

    /// The core has the page load `url`.
    internal func opens(_ url: URL) {
        opened = url
    }

    /// The core has the page show HTML that came with the command, and `navigation` loads it.
    internal func shows(_ navigation: WKNavigation?) {
        given = navigation
    }

    /// The main frame may go to `request`, and `type` says what leads there.
    internal func allows(_ request: URLRequest, by type: WKNavigationType, in web: WKWebView) {
        // WebKit cancels a step to what a form brought when it has no copy, and asks again to send the form
        let isSameStep = type == .formResubmitted && asked?.isStep == true && asked?.url == request.url
        let isStep = type == .backForward || isSameStep
        // the history keeps what a form sent with POST, and a new load does not have it
        let canRepeat = isStep || (type != .reload && request.httpMethod == "GET")
        allowed = canRepeat ? request.url.map { Address(url: $0, isStep: isStep) } : nil
        if given != nil, request.url?.absoluteString == Self.blank {
            // WebKit asks nothing about the answer of this load, so its scripts can run before the app hears of it
            ground.comes()
            paint(web)
        }
    }

    /// The load `navigation` began.
    internal func starts(_ navigation: WKNavigation?, in web: WKWebView) {
        current = navigation
        asked = allowed
        allowed = nil
        refused = nil
        if let given, navigation === given {
            self.given = nil
        } else {
            ground.stays()
            paint(web)
        }
    }

    /// The document `response` came for the load on its way, and `web` shows it next.
    internal func comes(_ response: URLResponse, in web: WKWebView) {
        if let opened, response.url == opened {
            isPdf = opened.scheme == scheme && response.mimeType == Self.pdf
        }
        ground.comes()
        paint(web)
    }

    /// The document of `navigation` shows.
    internal func commits(_ navigation: WKNavigation?, in web: WKWebView) {
        document = navigation
        asked = nil
        if ground.commits() {
            readGround(of: navigation, in: web)
        }
        paint(web)
    }

    /// The load `navigation` ended before its document showed, and `report` says how.
    internal func fails(_ navigation: WKNavigation?, _ report: PageReport, in web: WKWebView) {
        // the next load took its place already
        guard navigation === current else {
            return
        }
        ground.stays()
        paint(web)
        guard case .failed = report else {
            return
        }
        if ground.hasDocument, !isPdf {
            refused = asked
        }
        asked = nil
    }

    /// The page's process ended, and what it showed is gone.
    internal func processEnded(in web: WKWebView) {
        refused = nil
        document = nil
        ground.ended()
        paint(web)
    }

    // WebKit can bring a document back from the history as it was, and the colors can change while one comes
    private func readGround(of navigation: WKNavigation?, in web: WKWebView) {
        Task {
            let value = try? await web.callAsyncJavaScript(Self.groundScript, contentWorld: .defaultClient)
            guard document === navigation else {
                return
            }
            ground.drew(RGB(parsing: value as? String))
            paint(web)
        }
    }

    private func paint(_ web: WKWebView) {
        let color = ground.shown
        guard color != painted else {
            return
        }
        painted = color
        web.backgroundColor = color.uiColor
        web.scrollView.backgroundColor = color.uiColor
        web.underPageBackgroundColor = color.uiColor
        web.overrideUserInterfaceStyle = Contrast.ratio(color, .white) >= Contrast.text ? .dark : .light
        // the document that comes next asks for light or dark before the next layout
        web.updateTraitsIfNeeded()
    }

    deinit {
        // nothing to release
    }
}
