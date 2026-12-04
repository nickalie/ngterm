import XCTest

/// The steps of ``SessionSearchTests`` and ``SessionSearchOnAMachineTests`` on the session lists: a machine's sessions
/// and the machines' column, their search fields and their companions' controls.
internal enum SessionLists {
    // how many times a step that may not take is tried
    private static let tries = 3
    // how long a view that may come is waited for
    private static let wait: TimeInterval = 3
    // how long a press holds before it drags
    private static let hold: TimeInterval = 0.1
    // a drag down that refreshes the list, and a drag up that moves a row from under the search bar
    private static let pull: CGFloat = 400
    private static let push: CGFloat = -300
    // where a drag starts in its row: the middle, or near the top
    private static let middle: CGFloat = 0.5
    private static let nearTop: CGFloat = 0.1
    /// The machine's sessions pulled down from a row until the listing gives qa-jobs its status.
    ///
    /// A pull from the window's top edge would move an iPad's window instead.
    @MainActor
    internal static func refreshTheList(in app: XCUIApplication) {
        let row = CatalogDriving.row("qa-api", in: app)
        FakeApp.expect(row, "qa-api on the machine's sessions")
        let waiting = FakeApp.element(containing: "Waiting", in: app)
        for _ in 0..<tries where !waiting.waitForExistence(timeout: wait) {
            let start = row.coordinate(withNormalizedOffset: CGVector(dx: middle, dy: middle))
            start.press(forDuration: hold, thenDragTo: start.withOffset(CGVector(dx: 0, dy: pull)))
        }
        FakeApp.expect(waiting, "the status of qa-jobs after a refresh")
    }

    /// An iPad's soft keyboard, which the terminal keeps up beside the lists, put away with its own key.
    @MainActor
    internal static func hideTheKeyboard(in app: XCUIApplication) {
        guard UIDevice.current.userInterfaceIdiom == .pad else {
            return
        }
        let hide = NSPredicate(format: "label ==[c] 'Hide keyboard' OR label ==[c] 'Dismiss keyboard'")
        let key = app.keyboards.descendants(matching: .any).matching(hide).firstMatch
        if key.waitForExistence(timeout: wait) {
            key.tap()
        }
        FakeApp.expectGone(app.keyboards.firstMatch, "the soft keyboard")
    }

    /// The row `row` moved up from under a phone's search bar, which floats over the list's foot.
    @MainActor
    internal static func reveal(_ row: XCUIElement, in app: XCUIApplication) {
        let bar = app.searchFields.firstMatch
        let foot = app.windows.firstMatch.frame.midY
        guard bar.exists, bar.frame.minY > foot, row.frame.maxY > bar.frame.minY else {
            return
        }
        let start = row.coordinate(withNormalizedOffset: CGVector(dx: middle, dy: nearTop))
        start.press(forDuration: hold, thenDragTo: start.withOffset(CGVector(dx: 0, dy: push)))
    }

    /// The machines' column with the attached sessions.
    ///
    /// A phone goes back to it; an iPad shows it beside.
    @MainActor
    internal static func showColumn(in app: XCUIApplication) {
        let add = app.buttons["add-machine"]
        for _ in 0..<tries where ScreenRead.now({ ScreenRead.isShown(add) }) != .holds {
            app.navigationBars.buttons.element(boundBy: 0).tap()
        }
        FakeApp.expect(add, "the machines")
    }

    /// The machine's sessions, opened from the machines' column.
    @MainActor
    internal static func openTheMachineFromTheColumn(in app: XCUIApplication) {
        showColumn(in: app)
        CatalogDriving.openTheMachine(in: app)
    }

    /// An attached session's row in the column, by its name.
    ///
    /// The row's identifier holds the session's id.
    @MainActor
    internal static func sidebarRow(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH 'sidebar-session-' AND label BEGINSWITH %@", name))
            .firstMatch
    }

    /// The control over the companions of `name` in the column or on the machine's sessions.
    ///
    /// An iPad shows both lists, the column at the leading side.
    @MainActor
    internal static func companionsToggle(of name: String, column: Bool, in app: XCUIApplication) -> XCUIElement {
        leading(app.buttons.matching(identifier: "companions-\(name)"), first: column, "the companions of \(name)")
    }

    /// Checks that the control over the companions of `name` in the column or on the machine's sessions says `label`.
    @MainActor
    internal static func expectToggle(_ label: String, of name: String, column: Bool, in app: XCUIApplication) {
        XCTAssertEqual(companionsToggle(of: name, column: column, in: app).label, label)
    }

    /// The search field of the column (`column`) or of the machine's sessions, brought up when it is hidden.
    ///
    /// An iPad shows both lists, each with its own field, the column's at the leading side.
    @MainActor
    internal static func searchField(column: Bool, in app: XCUIApplication) -> XCUIElement {
        let fields = app.searchFields
        let open = app.buttons["Search"].firstMatch
        ScreenRead.expect("no search field and no Search button", lasting: 0) {
            let field = ScreenRead.isShown(fields.firstMatch)
            return field == .doesNotHold ? ScreenRead.isShown(open) : field
        }
        if ScreenRead.now({ ScreenRead.isShown(fields.firstMatch) }) == .doesNotHold {
            open.tap()
        }
        return leading(fields, first: column, "the search field")
    }

    /// The leading match of `query` when `first`, else the trailing one.
    ///
    /// `what` names it in a failure.
    @MainActor
    internal static func leading(_ query: XCUIElementQuery, first: Bool, _ what: String) -> XCUIElement {
        FakeApp.expect(query.firstMatch, what)
        let all = query.allElementsBoundByIndex.filter(\.exists)
        let sorted = all.sorted { $0.frame.minX < $1.frame.minX }
        guard let pick = first ? sorted.first : sorted.last else {
            return query.firstMatch
        }
        return pick
    }

    /// Types `text` into the list's search field, after it clears what the field held.
    @MainActor
    internal static func search(_ text: String, column: Bool, in app: XCUIApplication) {
        let field = searchField(column: column, in: app)
        field.tap()
        let clear = field.buttons["Clear text"]
        if clear.exists {
            clear.tap()
            // an iPad's field gives up the keyboard when it is cleared
            field.tap()
        }
        field.typeText(text)
    }

    /// Clears the search and closes it.
    @MainActor
    internal static func endSearch(column: Bool, in app: XCUIApplication) {
        let field = searchField(column: column, in: app)
        let clear = field.buttons["Clear text"]
        if clear.exists {
            clear.tap()
        }
        let cancel = app.buttons["Cancel"]
        if cancel.exists {
            cancel.tap()
        }
    }

    /// Opens the session `name` from the machine's sessions, which attaches it, and goes back to the list.
    @MainActor
    internal static func attach(_ name: String, in app: XCUIApplication) {
        let row = CatalogDriving.row(name, in: app)
        CatalogDriving.expectInList(row, name, in: app)
        reveal(row, in: app)
        row.tap()
        let take = app.buttons["Take control"]
        if take.waitForExistence(timeout: wait) {
            take.tap()
        }
        let title = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'session-title' AND label CONTAINS %@", name))
            .firstMatch
        FakeApp.expect(title, "the session view of \(name)")
        CatalogDriving.backToTheList(in: app)
        hideTheKeyboard(in: app)
    }
}
