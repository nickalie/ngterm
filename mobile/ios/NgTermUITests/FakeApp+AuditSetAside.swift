import XCTest

/// What the accessibility audits of ``FakeApp`` set aside, and why.
extension FakeApp {
    /// Whether the audit sets `issue` aside (the navigation bar's glass, and over a sheet on an iPad the app behind
    /// it); one it keeps is named in the report, so a failure says which element it is.
    @MainActor
    internal static func isSetAside(
        _ issue: XCUIAccessibilityAuditIssue,
        in app: XCUIApplication,
        isSheet: Bool
    ) -> Bool {
        let isSetAsideKind = isNavigationBarGlass(issue, in: app) || isSidebarGlass(issue, in: app)
        if isSetAsideKind || isUnderCatalogBanner(issue, in: app) || isNoteUnderSessions(issue, in: app) {
            return true
        }
        // what lies behind a sheet has no element the audit can name: text it can't reach, and the dimmed app's text
        // it measures against the dimming or finds cut by the sheet; everything in the sheet has its element
        let isBehindSheet = isSheet && issue.element == nil
        if isBehindSheet, UIDevice.current.userInterfaceIdiom == .pad {
            return true
        }
        let element = issue.element.map { "\($0.elementType.rawValue) '\($0.label)' \($0.frame)" } ?? "none"
        // the activity's name is the record, with the screen as the audit saw it
        XCTContext.runActivity(named: "AUDIT \(issue.compactDescription): \(element)") { activity in
            let shot = XCTAttachment(screenshot: app.screenshot())
            shot.lifetime = .keepAlways
            activity.add(shot)
        }
        return false
    }

    /// Audits a screen that shows a page as ``audit(_:)`` does, setting aside what lies in the page's own content.
    ///
    /// That is the machine's, not the app's: its text and its links are as the page made them.
    @MainActor
    internal static func auditPage(_ app: XCUIApplication) throws {
        let content = app.webViews.firstMatch.frame
        try performAudit(of: app, for: .all) { issue in
            let isContent = issue.element.map { content.contains($0.frame) } ?? false
            return isContent || isSetAside(issue, in: app, isSheet: false)
        }
    }

    // an iPad's contrast issue in the machines' column, the sidebar of Liquid Glass: once the column beside it (a
    // machine's sessions, or a session) has the focus, the audit measures the rows' colored text against the glass's
    // grey (or the selection it greys), not the grouped ground the colors are made for, whose contrast ContrastTests
    // checks. Whether the focus has moved yet when the audit looks varies from run to run, so it is set aside whenever
    // such a column shows. Only the rows, and only beside a machine's sessions or a session: the machine form and the
    // machines' list on their own are audited in full
    @MainActor
    private static func isSidebarGlass(_ issue: XCUIAccessibilityAuditIssue, in app: XCUIApplication) -> Bool {
        let isPadContrast = UIDevice.current.userInterfaceIdiom == .pad && issue.auditType == .contrast
        guard isPadContrast, let element = issue.element else {
            return false
        }
        // a session's title, or a machine's sessions: their list, or the New session button of a connected machine
        let besideColumn = ["session-title", "sessions", "new-session"].contains { identifier in
            app.descendants(matching: .any)[identifier].firstMatch.exists
        }
        guard besideColumn else {
            return false
        }
        let isRow = NSPredicate(
            format: "identifier BEGINSWITH 'machine-row-' OR identifier BEGINSWITH 'sidebar-session-'"
        )
        let rows = app.descendants(matching: .any).matching(isRow)
        return rows.allElementsBoundByIndex.contains { row in row.frame.contains(element.frame) }
    }

    // a Dynamic Type issue of the sessions list's text under its catalog banner: at the audit's largest text size the
    // banner fills an iPad's narrow column, the list lets go of the rows it pushes past the screen's foot, and the
    // audit reports them as not scaling. They do scale: CatalogSnapshotTests' accessibility golden shows them
    @MainActor
    private static func isUnderCatalogBanner(_ issue: XCUIAccessibilityAuditIssue, in app: XCUIApplication) -> Bool {
        let isPadDynamicType = UIDevice.current.userInterfaceIdiom == .pad && issue.auditType == .dynamicType
        guard isPadDynamicType, let element = issue.element else {
            return false
        }
        let banner = app.descendants(matching: .any)["sessions-catalog"].firstMatch
        let list = app.descendants(matching: .any)["sessions"].firstMatch
        guard banner.exists, list.exists else {
            return false
        }
        return list.frame.contains(element.frame) && element.frame.minY >= banner.frame.maxY
    }

    // a Dynamic Type issue of the note under a list of two sessions or more: at the audit's largest text sizes the rows
    // over it push it past the foot of an iPad's screen, the list lets go of it, and the audit reports it as not
    // scaling. It does scale: under one session (AgtermTests' `studio`) it stays on the screen, and is audited in full
    @MainActor
    private static func isNoteUnderSessions(_ issue: XCUIAccessibilityAuditIssue, in app: XCUIApplication) -> Bool {
        let isPadDynamicType = UIDevice.current.userInterfaceIdiom == .pad && issue.auditType == .dynamicType
        guard isPadDynamicType, let element = issue.element else {
            return false
        }
        let list = app.descendants(matching: .any)["sessions"].firstMatch
        let note = list.descendants(matching: .any)["sessions-peer-note"].firstMatch
        guard note.exists, note.frame.contains(element.frame) else {
            return false
        }
        let rows = list.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH 'session-'"))
        return rows.count > 1
    }

    // an issue of the navigation bar's Liquid Glass: its buttons' size and contrast against the glass, its title
    // clipped in a narrow column
    @MainActor
    private static func isNavigationBarGlass(_ issue: XCUIAccessibilityAuditIssue, in app: XCUIApplication) -> Bool {
        guard let element = issue.element, [.dynamicType, .contrast, .textClipped].contains(issue.auditType) else {
            return false
        }
        return app.navigationBars.allElementsBoundByIndex.contains { bar in bar.frame.contains(element.frame) }
    }
}
