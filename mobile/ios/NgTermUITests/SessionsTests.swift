import XCTest

/// A machine's sessions on the fake core: New session in one tap and named, each landing in its session, and End; and
/// the New session button's menu under a press that the first listing lands in, with sessions and with none.
internal final class SessionsTests: XCTestCase {
    // the cue that lets the held listings land (FakeCues.Cue.listingLands)
    private static let listingLands = "listing-lands"
    // a press the listing lands in the middle of, however late XCTest starts it after the call
    private static let menuPress: TimeInterval = 4
    private static let landsInPress: TimeInterval = 2

    @MainActor
    internal func testThePlusMenuOpensWhenTheSessionsLandUnderThePress() {
        let arguments = ["-ngterm-fake-session", "-ngterm-fake-listing-held"]
        let app = FakeApp.launch(withKey: true, arguments: arguments, for: self)
        app.descendants(matching: .any)["machine-row-split"].firstMatch.tap()
        pressThePlusAsTheListingLands(on: "split", in: app)
        // the listing landed under the press: the list shows behind the menu
        FakeApp.expect(app.descendants(matching: .any)["session-work"].firstMatch, "the listed session")
    }

    @MainActor
    internal func testThePlusMenuOpensWhenNoSessionsLandUnderThePress() throws {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-listing-held"], for: self)
        // a host the fake world connects at once, with no sessions
        try FakeApp.addMachine(host: "box.lan", user: "nick", in: app, audit: false)
        FakeApp.expectRow("box.lan", reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-box.lan"].firstMatch.tap()
        pressThePlusAsTheListingLands(on: "box.lan", in: app)
        FakeApp.expect(FakeApp.element(containing: "No sessions on box.lan", in: app), "the empty state")
    }

    // a long press on the + that the held listing lands in the middle of opens its menu
    @MainActor
    private func pressThePlusAsTheListingLands(on machine: String, in app: XCUIApplication) {
        let reading = FakeApp.element(containing: "Reading the sessions on \(machine)", in: app)
        FakeApp.expect(reading, "the sessions being read")
        let new = app.buttons["new-session"]
        FakeApp.expect(new, "New session")
        DispatchQueue.global().asyncAfter(deadline: .now() + Self.landsInPress) {
            FakeApp.cue(Self.listingLands)
        }
        new.press(forDuration: Self.menuPress)
        FakeApp.expect(app.buttons["new-named-session"], "New named session in the button's menu")
    }

    @MainActor
    internal func testNewSessionLandsInItThenEndsFromTheList() throws {
        let app = FakeApp.launch(withKey: true, for: self)
        // a host the fake world connects at once, with no sessions
        try FakeApp.addMachine(host: "box.lan", user: "nick", in: app, audit: false)
        FakeApp.expectRow("box.lan", reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-box.lan"].firstMatch.tap()

        let empty = FakeApp.element(containing: "No sessions on box.lan", in: app)
        FakeApp.expect(empty, "empty state")
        try FakeApp.audit(app)

        let newSession = app.buttons["new-session"]
        newSession.tap()
        let title = app.descendants(matching: .any)["session-title"].firstMatch
        FakeApp.expect(title, "the new session's view")
        FakeApp.expect(FakeApp.element(containing: "session 1", in: app), "the session the machine named")
        let name = app.textFields["session-name"]
        XCTAssertFalse(name.exists, "a sheet came up on the way")
        endShownSession(named: "session 1", in: app)
        FakeApp.expect(empty, "empty state after the End")

        newSession.press(forDuration: 1)
        let named = app.buttons["new-named-session"]
        FakeApp.expect(named, "New named session in the button's menu")
        named.tap()
        FakeApp.expect(name, "New session sheet")
        try FakeApp.auditSheet(app)
        name.tap()
        name.typeText("api")
        app.buttons["create-session"].tap()
        FakeApp.expect(title, "the named session's view")
        FakeApp.expect(FakeApp.element(containing: "api", in: app), "the named session")
        // the sheet goes with an animation: one read just after the view shows can still find it
        FakeApp.expectGone(name, "New session sheet")

        let row = app.descendants(matching: .any)["session-api"].firstMatch
        if !row.exists {
            app.navigationBars.buttons.element(boundBy: 0).tap()
            FakeApp.expectGone(app.buttons["session-menu"], "the session's menu button")
        }
        FakeApp.expect(row, "the new session's row")
        FakeApp.settleBars(in: app)
        try FakeApp.audit(app)

        row.swipeLeft()
        let swiped = app.buttons["End session"].firstMatch
        FakeApp.expect(swiped, "End session swipe action")
        swiped.tap()
        FakeApp.expect(FakeApp.element(containing: "End api?", in: app), "End session confirmation")
        confirmEnd(in: app)

        FakeApp.expect(empty, "empty state after the End")
        XCTAssertFalse(row.exists)
    }

    @MainActor
    private func endShownSession(named name: String, in app: XCUIApplication) {
        app.buttons["session-menu"].tap()
        let end = app.buttons["session-end"]
        FakeApp.expect(end, "End session in the session's menu")
        end.tap()
        FakeApp.expect(FakeApp.element(containing: "End \(name)?", in: app), "End session confirmation")
        confirmEnd(in: app)
        let title = app.descendants(matching: .any)["session-title"].firstMatch
        FakeApp.expectGone(title, "the session view", lasting: 10)
    }

    @MainActor
    private func confirmEnd(in app: XCUIApplication) {
        let confirm = app.buttons.matching(identifier: "End session").allElementsBoundByIndex.first(where: \.isHittable)
        guard let confirm else {
            XCTFail("no End session in the confirmation")
            return
        }
        confirm.tap()
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
