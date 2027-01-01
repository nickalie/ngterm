import XCTest

/// Text written whole for a session's terminal on the fake core: More's Compose text, more than one line, the paste
/// confirmation, and the draft that a swipe, an ask or the session's end leaves.
internal final class ComposeTests: XCTestCase {
    // the terminal's screen after the prompt, once `text` went there
    @MainActor
    private static func screen(showing text: String, in app: XCUIApplication) -> XCUIElement {
        app.textViews.matching(NSPredicate(format: "value CONTAINS %@", "$ \(text)")).firstMatch
    }

    // the app on `work`'s session view with the compose sheet open, and its text area
    @MainActor
    private static func compose(in app: XCUIApplication) -> XCUIElement {
        let menu = app.buttons["session-menu"]
        FakeApp.expect(menu, "the session's More")
        menu.tap()
        let item = app.buttons["Compose text"]
        FakeApp.expect(item, "Compose text in More")
        item.tap()
        let area = app.textViews["compose-text"]
        FakeApp.expect(area, "the compose sheet's text")
        return area
    }

    @MainActor
    private func openSession(_ arguments: [String] = []) -> XCUIApplication {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-session"] + arguments, for: self)
        FakeApp.showMachines(in: app)
        FakeApp.expectRow("split", reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-split"].firstMatch.tap()
        let row = app.descendants(matching: .any)["session-work"].firstMatch
        FakeApp.expect(row, "the session's row")
        row.tap()
        return app
    }

    @MainActor
    internal func testLinesOfTextGoToTheTerminalOnceConfirmed() throws {
        let app = openSession()
        let area = Self.compose(in: app)
        XCTAssertFalse(app.buttons["compose-insert"].isEnabled, "nothing to insert yet")
        try FakeApp.auditSheet(app)
        area.typeText("make\nmake test")
        app.buttons["compose-insert"].tap()
        let paste = app.alerts.buttons["Paste"]
        FakeApp.expect(paste, "the question about text that can run a command")
        paste.tap()
        FakeApp.expectGone(area, "the compose sheet")
        FakeApp.expect(Self.screen(showing: "make make test", in: app), "the text in the terminal")
    }

    @MainActor
    internal func testCancelGivesTheTextUp() {
        let app = openSession()
        Self.compose(in: app).typeText("ls")
        app.buttons["compose-cancel"].tap()
        FakeApp.expectGone(app.textViews["compose-text"], "the compose sheet")
        let area = Self.compose(in: app)
        XCTAssertEqual(area.value as? String, "", "a given up text is no draft")
        area.typeText("pwd")
        app.buttons["compose-insert"].tap()
        FakeApp.expect(Self.screen(showing: "pwd", in: app), "the text in the terminal")
    }

    @MainActor
    internal func testASwipeKeepsTheTextForTheNextComposeText() {
        let app = openSession()
        let area = Self.compose(in: app)
        area.typeText("make")
        // to the screen's foot: a swipe over the bar's height alone leaves an iPad's sheet where it is over a keyboard
        let foot = app.windows.firstMatch.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.98))
        let middle = CGVector(dx: 0.5, dy: 0.5)
        let bar = app.navigationBars["Text for work"].coordinate(withNormalizedOffset: middle)
        bar.press(forDuration: 0.05, thenDragTo: foot, withVelocity: .fast, thenHoldForDuration: 0)
        FakeApp.expectGone(area, "the compose sheet")
        XCTAssertEqual(Self.compose(in: app).value as? String, "make", "a swiped sheet's text is a draft")
    }

    @MainActor
    internal func testAnAskTakesTheSheetsPlaceAndTheTextComesBackAfterIt() {
        let app = openSession(["-ngterm-fake-session-end"])
        let area = Self.compose(in: app)
        area.typeText("make")
        FakeApp.cue("ask-comes")
        let deploy = app.buttons["ask-button-deploy"]
        FakeApp.expect(deploy, "the ask in the compose sheet's place")
        deploy.tap()
        FakeApp.expectGone(deploy, "the ask's sheet")
        FakeApp.expect(area, "the compose sheet again")
        XCTAssertEqual(area.value as? String, "make", "the ask left the text as it was")
        app.buttons["compose-cancel"].tap()
        FakeApp.expect(FakeApp.element(containing: "Deploying to production", in: app), "the user's own answer")
    }

    @MainActor
    internal func testASessionClosedOnItsOriginLeavesTheSheetAndItsTextUntilTheUserClosesIt() {
        let app = openSession(["-ngterm-fake-session-end"])
        let area = Self.compose(in: app)
        area.typeText("make")
        FakeApp.cue("session-end")
        FakeApp.expect(FakeApp.element(containing: "This pane has closed.", in: app), "why the text can't go there")
        XCTAssertEqual(area.value as? String, "make", "the text is there to copy")
        XCTAssertFalse(app.buttons["compose-insert"].isEnabled)
        app.buttons["compose-cancel"].tap()
        FakeApp.expectGone(area, "the compose sheet")
        FakeApp.expect(FakeApp.element(containing: "No sessions on split", in: app), "the machine's empty list")
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
