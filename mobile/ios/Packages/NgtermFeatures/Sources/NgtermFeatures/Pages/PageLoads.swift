import NgtermCore
import NgtermDesign
import UIKit
import WebKit

/// What the loads of a page's main frame leave behind: the ground under the document that shows.
@MainActor
internal final class PageLoads {
    // the custom property that the core's theme gives each document
    private static let groundScript = """
        return getComputedStyle(document.documentElement).getPropertyValue('--ngterm-background').trim();
        """

    private var ground: PageGround
    private var painted: RGB?
    // the load on its way
    private var current: WKNavigation?
    // the load of the document that shows
    private var document: WKNavigation?

    /// The loads of a page made with `setup`, on `background` at first.
    internal init(setup: PageSetup, background: RGB) {
        ground = PageGround(background, isThemed: setup.scripts.contains { $0.source.contains("color-scheme:") })
    }

    /// Draws `background` in `web` as soon as its document may have it (``PageGround``).
    internal func wear(_ background: RGB, in web: WKWebView) {
        ground.wear(background)
        paint(web)
    }

    /// The load `navigation` began.
    internal func starts(_ navigation: WKNavigation?, in web: WKWebView) {
        current = navigation
        ground.stays()
        paint(web)
    }

    /// A document came for the load on its way, and `web` shows it next.
    internal func comes(in web: WKWebView) {
        ground.comes()
        paint(web)
    }

    /// The document of `navigation` shows.
    internal func commits(_ navigation: WKNavigation?, in web: WKWebView) {
        document = navigation
        if ground.commits() {
            readGround(of: navigation, in: web)
        }
        paint(web)
    }

    /// The load `navigation` ended before its document showed.
    internal func fails(_ navigation: WKNavigation?, in web: WKWebView) {
        // the next load took its place already
        guard navigation === current else {
            return
        }
        ground.stays()
        paint(web)
    }

    /// The page's process ended, and what it showed is gone.
    internal func processEnded(in web: WKWebView) {
        document = nil
        ground.ended()
        paint(web)
    }

    // WebKit can bring a document back from the history as it was, in the colors of then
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
