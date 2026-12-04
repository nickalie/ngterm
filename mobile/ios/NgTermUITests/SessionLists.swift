import UIKit
import XCUIAutomation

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
    // an iPad shows the column's search field and the machine's sessions' field
    private static let padFields = 2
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
        for _ in 0..<tries where ScreenRead.now({ ScreenRead.isShown(add) }) == .doesNotHold {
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
    @MainActor
    internal static func companionsToggle(of name: String, column: Bool, in app: XCUIApplication) -> XCUIElement {
        let toggles = app.buttons.matching(identifier: "companions-\(name)")
        return inList(toggles, column: column, "the companions of \(name)", in: app)
    }

    /// Waits until the control over the companions of `name` in the column or on the machine's sessions says `label`.
    @MainActor
    internal static func expectToggle(_ label: String, of name: String, column: Bool, in app: XCUIApplication) {
        let toggle = companionsToggle(of: name, column: column, in: app)
        ScreenRead.expect("no \(label)", lasting: 0) {
            ScreenRead.shows(toggle, matching: NSPredicate(format: "label == %@", label))
        }
    }

    /// The search field of the column (`column`) or of the machine's sessions, brought up when it is hidden.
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
        return inList(fields, column: column, "the search field", in: app)
    }

    /// The match of `query` in the column (`column`) or on the machine's sessions, from completed reads of each match.
    ///
    /// A phone shows one list at a time. An iPad shows both, each with its own search field: the machine's sessions
    /// start at the leading edge of the trailing field. `what` names the match in a failure.
    @MainActor
    internal static func inList(
        _ query: XCUIElementQuery,
        column: Bool,
        _ what: String,
        in app: XCUIApplication
    ) -> XCUIElement {
        var pick: XCUIElement?
        ScreenRead.expect("no \(what) in its list", lasting: 0) {
            guard let found = try? frames(of: query) else {
                return .failed
            }
            guard UIDevice.current.userInterfaceIdiom == .pad else {
                pick = found.first?.element
                return ScreenRead.Answer(pick != nil)
            }
            guard let fields = try? frames(of: app.searchFields) else {
                return .failed
            }
            guard fields.count == padFields, let edge = fields.map(\.frame.minX).max() else {
                return .doesNotHold
            }
            pick = found.first { ($0.frame.midX < edge) == column }?.element
            return ScreenRead.Answer(pick != nil)
        }
        return pick ?? query.firstMatch
    }

    /// What `query` matches, each with its frame, read one by one until a read finds no match.
    ///
    /// It throws when a read did not complete: a failed read of the whole list (`allElementsBoundByIndex`) would show
    /// no match.
    @MainActor
    private static func frames(of query: XCUIElementQuery) throws -> [(element: XCUIElement, frame: CGRect)] {
        var found: [(element: XCUIElement, frame: CGRect)] = []
        while true {
            let element = query.element(boundBy: found.count)
            do {
                found.append((element, try element.snapshot().frame))
            } catch let error where ScreenRead.reading(after: error) == .absent {
                return found
            }
        }
    }

    /// Types `text` into the list's search field, after it clears what the field held.
    @MainActor
    internal static func search(_ text: String, column: Bool, in app: XCUIApplication) {
        let field = searchField(column: column, in: app)
        field.tap()
        if clearIfFilled(field) {
            // an iPad's field gives up the keyboard when it is cleared
            field.tap()
        }
        field.typeText(text)
    }

    /// Clears the search and closes it.
    @MainActor
    internal static func endSearch(column: Bool, in app: XCUIApplication) {
        clearIfFilled(searchField(column: column, in: app))
        let cancel = app.buttons["Cancel"]
        if ScreenRead.now({ ScreenRead.isShown(cancel) }) == .holds {
            cancel.tap()
        }
    }

    /// Clears `field` with its own button when it holds text, and tells whether it did.
    @MainActor
    @discardableResult
    private static func clearIfFilled(_ field: XCUIElement) -> Bool {
        let clear = field.buttons["Clear text"]
        guard ScreenRead.now({ ScreenRead.isShown(clear) }) == .holds else {
            return false
        }
        clear.tap()
        FakeApp.expectGone(clear, "the text of the search field")
        return true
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
