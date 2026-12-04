import XCTest

/// Searching and collapsing the session lists as a user does, on the fake core's `split`: work, notes and review
/// (work's companion), on the machine's sessions and in the machines' column under it.
internal final class SessionSearchTests: XCTestCase {
    private static let arguments = ["-ngterm-fake-session", "-ngterm-fake-companion"]

    @MainActor private static var isPad: Bool {
        UIDevice.current.userInterfaceIdiom == .pad
    }

    @MainActor
    private static func row(_ id: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["session-\(id)"].firstMatch
    }

    @MainActor
    private static func sidebarRow(_ id: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["sidebar-session-\(id)"].firstMatch
    }

    @MainActor
    private static func openSplit(in app: XCUIApplication) {
        FakeApp.showMachines(in: app)
        FakeApp.expectRow("split", reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-split"].firstMatch.tap()
        FakeApp.expect(row("notes", in: app), "split's sessions")
    }

    @MainActor
    private static func expectLabel(of element: XCUIElement, _ label: String) {
        ScreenRead.expect("no \(label)", lasting: 0) {
            ScreenRead.shows(element, matching: NSPredicate(format: "label == %@", label))
        }
    }

    @MainActor
    internal func testASearchKeepsAMatchUnderItsParentAndSaysWhenNoneMatch() {
        let app = FakeApp.launch(withKey: true, arguments: Self.arguments, for: self)
        Self.openSplit(in: app)
        SessionLists.search("review", column: false, in: app)
        FakeApp.expectGone(Self.row("notes", in: app), "notes, which the search doesn't find")
        FakeApp.expect(Self.row("review", in: app), "the match")
        FakeApp.expect(Self.row("work", in: app), "the match's parent")
        SessionLists.search("zzz", column: false, in: app)
        FakeApp.expect(app.descendants(matching: .any)["sessions-no-match"].firstMatch, "the no-results view")
        SessionLists.endSearch(column: false, in: app)
        FakeApp.expect(Self.row("notes", in: app), "every session again")
    }

    @MainActor
    internal func testCollapsingASessionHidesItsCompanionsUntilItIsExpanded() {
        let app = FakeApp.launch(withKey: true, arguments: Self.arguments, for: self)
        Self.openSplit(in: app)
        let toggle = SessionLists.companionsToggle(of: "work", column: false, in: app)
        Self.expectLabel(of: toggle, "Hide the companions of work")
        toggle.tap()
        FakeApp.expectGone(Self.row("review", in: app), "the collapsed companion")
        FakeApp.expect(FakeApp.element(containing: "1 companion", in: app), "the hidden companions' count")
        Self.expectLabel(of: toggle, "Show the 1 companion of work")

        // a match inside the collapsed family opens it while the search holds
        SessionLists.search("review", column: false, in: app)
        FakeApp.expect(Self.row("review", in: app), "the match inside the collapsed family")
        SessionLists.endSearch(column: false, in: app)
        FakeApp.expectGone(Self.row("review", in: app), "the companion, collapsed again")

        SessionLists.companionsToggle(of: "work", column: false, in: app).tap()
        FakeApp.expect(Self.row("review", in: app), "the companion, expanded")
    }

    @MainActor
    internal func testTheMachinesSearchAndCollapseTheAttachedSessions() {
        let app = FakeApp.launch(withKey: true, arguments: Self.arguments, for: self)
        Self.openSplit(in: app)
        for id in ["review", "work", "notes"] {
            Self.row(id, in: app).tap()
            if !Self.isPad {
                app.navigationBars.buttons.element(boundBy: 0).tap()
                FakeApp.expect(Self.row("notes", in: app), "split's sessions")
            }
        }
        let add = app.buttons["add-machine"]
        for _ in 0..<2 where !add.exists {
            app.navigationBars.buttons.element(boundBy: 0).tap()
        }
        FakeApp.expect(add, "the machines")
        FakeApp.expect(Self.sidebarRow("review", in: app), "the attached companion under its machine")

        SessionLists.companionsToggle(of: "work", column: true, in: app).tap()
        FakeApp.expectGone(Self.sidebarRow("review", in: app), "the collapsed companion")
        FakeApp.expect(Self.sidebarRow("notes", in: app), "another family")

        SessionLists.search("notes", column: true, in: app)
        FakeApp.expectGone(Self.sidebarRow("work", in: app), "work, which the search doesn't find")
        FakeApp.expect(Self.sidebarRow("notes", in: app), "the match")
        SessionLists.search("zzz", column: true, in: app)
        FakeApp.expect(app.descendants(matching: .any)["machines-no-match"].firstMatch, "the no-results view")
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
