/// The core's calls about the pages that a machine opened: over an attached session, over one of its panes, or as a
/// session of their own.
///
/// The core decides everything about a page (crates/ngterm-mobile, pages.rs), and the app draws one web view for each.
/// A page arrives as ``MobileEvent/pageOpened(page:setup:)`` with the whole setup of its web view, which then does each
/// ``MobileEvent/pageCommand(pageId:command:)`` in order and reports what it did. A synchronous call hands its command
/// to the core and returns; it throws only ``MobileError/Stopped``.
public protocol PageCoreClient: AnyObject, Sendable {
    /// Whether the app shows the pages of its machines; off at first, and then a machine keeps its pages to itself.
    ///
    /// The app says so once, before it attaches a session.
    func showPages(_ shows: Bool) throws

    /// The colors the pages are drawn in, those open now included.
    func setPageTheme(_ theme: PageTheme) throws

    /// Shows the page session `sessionId` of `machineId` until ``closePageSession(machineId:sessionId:)``.
    ///
    /// Its state arrives as ``MobileEvent/pageSession(machineId:sessionId:state:)`` and its page as
    /// ``MobileEvent/pageOpened(page:setup:)``. A lost connection comes back by itself; a session that failed is opened
    /// again.
    func openPageSession(machineId: String, sessionId: String) throws

    /// Leaves a page session, which stays on its machine.
    func closePageSession(machineId: String, sessionId: String) throws

    /// Closes a page, on its machine too; a page session is only left.
    func closePage(pageId: String) throws

    /// Hides a page, which stays loaded, or shows it again.
    ///
    /// A page session never hides.
    func hidePage(pageId: String, hidden: Bool) throws

    /// Loads again what a page shows.
    func reloadPage(pageId: String) throws

    /// Goes a step back in a page, or `forward`.
    func navigatePage(pageId: String, forward: Bool) throws

    /// Opens the search field of a page that shows a text file or a log.
    func searchPage(pageId: String) throws

    /// What the web view of a page did.
    func pageReport(pageId: String, report: PageReport) throws

    /// The file at `address`, which has the scheme of the page's files or is the address of its text.
    ///
    /// It throws why the page does not get it (``PageError/Refused(reason:)``).
    nonisolated(nonsending) func pageResource(pageId: String, address: String) async throws -> PageFile

    /// The answer, as JSON, to the request `body`, the JSON that the page's main frame posted to the handler that
    /// replies.
    ///
    /// A request of another frame never comes here.
    nonisolated(nonsending) func pageRequest(pageId: String, body: String) async throws -> String

    /// What the web view of a page must do with a navigation to `address`, before it loads anything; `clicked` when
    /// the user followed a link.
    ///
    /// A page that is gone refuses each one.
    nonisolated(nonsending) func pageNavigation(
        pageId: String,
        address: String,
        target: PageTarget,
        clicked: Bool
    ) async -> PageNavigation
}
