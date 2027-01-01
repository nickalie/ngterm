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
    ///
    /// A document that has its colors from the core keeps the ground that it came with, and the next one gets this.
    func wear(_ background: RGB)

    /// Asks again for the address that the page did not get while a document of it shows.
    ///
    /// It returns `false` when there is none, and when the core must load the page itself again (a PDF page, a form
    /// that the page sent with POST, or the document that shows).
    func retry() -> Bool

    /// Ends the page: it loads nothing more, and what it kept goes.
    func close()
}
