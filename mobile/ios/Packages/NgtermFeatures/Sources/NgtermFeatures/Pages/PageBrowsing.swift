import NgtermCore
import NgtermDesign
import UIKit

/// What draws a page: its web view (``PageBrowser``), or a stand-in that a test gives.
@preconcurrency
@MainActor
public protocol PageBrowsing: AnyObject {
    /// The view that shows the page, for as long as the page is open.
    var view: UIView { get }

    /// Does `command`, after those before it.
    func perform(_ command: PageCommand)

    /// Draws `background` behind the page, which is light or dark as that color is.
    func wear(_ background: RGB)

    /// Ends the page: it loads nothing more, and what it kept goes.
    func close()
}
