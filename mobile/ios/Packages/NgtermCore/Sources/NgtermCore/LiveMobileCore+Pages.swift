import NgtermCoreBindings

// The live core's calls about pages, each the call of the same name of crates/ngterm-mobile's api.rs.
extension LiveMobileCore {
    /// Whether the app shows the pages of its machines (api.rs's `show_pages`).
    public func showPages(_ shows: Bool) throws {
        try core.showPages(shows: shows)
    }

    /// Draws the pages in the colors of `theme` (api.rs's `set_page_theme`).
    public func setPageTheme(_ theme: PageTheme) throws {
        try core.setPageTheme(theme: theme)
    }

    /// Shows a page session (api.rs's `open_page_session`).
    public func openPageSession(machineId: String, sessionId: String) throws {
        try core.openPageSession(machineId: machineId, sessionId: sessionId)
    }

    /// Leaves a page session (api.rs's `close_page_session`).
    public func closePageSession(machineId: String, sessionId: String) throws {
        try core.closePageSession(machineId: machineId, sessionId: sessionId)
    }

    /// Closes a page (api.rs's `close_page`).
    public func closePage(pageId: String) throws {
        try core.closePage(pageId: pageId)
    }

    /// Hides a page or shows it again (api.rs's `hide_page`).
    public func hidePage(pageId: String, hidden: Bool) throws {
        try core.hidePage(pageId: pageId, hidden: hidden)
    }

    /// Loads again what a page shows (api.rs's `reload_page`).
    public func reloadPage(pageId: String) throws {
        try core.reloadPage(pageId: pageId)
    }

    /// Goes a step back in a page, or `forward` (api.rs's `navigate_page`).
    public func navigatePage(pageId: String, forward: Bool) throws {
        try core.navigatePage(pageId: pageId, forward: forward)
    }

    /// Opens the search field of a text page (api.rs's `search_page`).
    public func searchPage(pageId: String) throws {
        try core.searchPage(pageId: pageId)
    }

    /// Tells what a page's web view did (api.rs's `page_report`).
    public func pageReport(pageId: String, report: PageReport) throws {
        try core.pageReport(pageId: pageId, report: report)
    }

    /// Reads a file of a page (api.rs's `page_resource`).
    nonisolated(nonsending) public func pageResource(pageId: String, address: String) async throws -> PageFile {
        try await abandoningOnCancel { [core] in try await core.pageResource(pageId: pageId, address: address) }
    }

    /// Answers a request of a page (api.rs's `page_request`).
    nonisolated(nonsending) public func pageRequest(pageId: String, body: String) async throws -> String {
        try await abandoningOnCancel { [core] in try await core.pageRequest(pageId: pageId, body: body) }
    }

    /// Decides a navigation of a page (api.rs's `page_navigation`).
    nonisolated(nonsending) public func pageNavigation(
        pageId: String,
        address: String,
        target: PageTarget,
        clicked: Bool
    ) async -> PageNavigation {
        await core.pageNavigation(pageId: pageId, address: address, target: target, clicked: clicked)
    }
}
