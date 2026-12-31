import XCTest

/// The pages of `split` in the app on the fake core (the app's `FakePagesWorld`), drawn by the app's own web view.
///
/// `guide.html` covers `work` as it is attached: a link in it and the bar's Back move in it, Hide shows the terminal
/// under it with a strip that brings it back, Close ends it, and so does its origin. The page session `docs` opens from
/// the machine's sessions, says when its connection goes, and closes.
internal final class PageTests: XCTestCase {
    private static let bar = "page-bar"

    @MainActor
    private static func anything(_ identifier: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)[identifier].firstMatch
    }

    // the page's own text `text`, drawn by the web view
    @MainActor
    private static func content(_ text: String, in app: XCUIApplication) -> XCUIElement {
        app.webViews.staticTexts[text].firstMatch
    }

    @MainActor
    private static func terminal(in app: XCUIApplication) -> XCUIElement {
        app.textViews.matching(NSPredicate(format: "value CONTAINS %@", "P1 ready")).firstMatch
    }

    // the app on the sessions of `split`, with the row `name` tapped
    @MainActor
    private func open(_ name: String) -> XCUIApplication {
        let arguments = ["-ngterm-fake-session", "-ngterm-fake-pages"]
        let app = FakeApp.launch(withKey: true, arguments: arguments, for: self)
        FakeApp.showMachines(in: app)
        FakeApp.expectRow("split", reads: "Connected", in: app)
        Self.anything("machine-row-split", in: app).tap()
        let row = Self.anything("session-\(name)", in: app)
        FakeApp.expect(row, "the row \(name)")
        row.tap()
        FakeApp.expect(Self.anything(Self.bar, in: app), "the page's bar")
        return app
    }

    @MainActor
    internal func testAPageCoversItsSessionMovesHidesAndCloses() throws {
        let app = open("work")
        FakeApp.expect(Self.content("Split a session", in: app), "the page's first step")
        XCTAssertFalse(app.buttons["page-back"].isEnabled, "Back takes a tap on the first step")
        FakeApp.attachScreen("page-first-step")
        try FakeApp.auditPage(app)

        app.webViews.links["Go to the second step"].firstMatch.tap()
        FakeApp.expect(Self.content("Close the split", in: app), "the page's second step")
        let back = app.buttons["page-back"]
        ScreenRead.expect("Back stayed off", lasting: 0) {
            ScreenRead.shows(back, matching: NSPredicate(format: "enabled == true"))
        }
        back.tap()
        FakeApp.expect(Self.content("Split a session", in: app), "the first step again")

        app.buttons["page-hide"].tap()
        let show = app.buttons["page-show"]
        FakeApp.expect(show, "Show in the hidden page's strip")
        FakeApp.expect(Self.terminal(in: app), "the terminal the page covered")
        FakeApp.attachScreen("page-hidden")
        show.tap()
        FakeApp.expect(Self.content("Split a session", in: app), "the page as it was")
        FakeApp.expectGone(Self.terminal(in: app), "the terminal under the page, for VoiceOver,")

        app.buttons["page-close"].tap()
        FakeApp.expectGone(Self.anything(Self.bar, in: app), "the page's bar")
        FakeApp.expect(Self.terminal(in: app), "the terminal after the page")
    }

    @MainActor
    internal func testAPageItsOriginTakesBackGoes() {
        let app = open("work")
        FakeApp.expect(Self.content("Split a session", in: app), "the page")
        FakeApp.cue("page-taken")
        FakeApp.expectGone(Self.anything(Self.bar, in: app), "the page's bar")
        FakeApp.expect(Self.terminal(in: app), "the terminal under the page")
    }

    @MainActor
    internal func testAPageSessionOpensReconnectsAndCloses() {
        let app = open("docs")
        FakeApp.expect(Self.content("All the docs", in: app), "the page session's page")
        XCTAssertFalse(app.buttons["page-hide"].exists, "a page session offers Hide")
        FakeApp.attachScreen("page-session")

        let lost = FakeApp.element(containing: "Connection to split lost", in: app)
        FakeApp.cue("page-lost")
        FakeApp.expect(lost, "the word on the lost connection")
        XCTAssertTrue(Self.content("All the docs", in: app).exists, "the page went with its connection")
        FakeApp.attachScreen("page-session-reconnecting")
        FakeApp.cue("page-back")
        FakeApp.expectGone(lost, "the word on the lost connection")

        app.buttons["page-close"].tap()
        FakeApp.expectGone(Self.anything(Self.bar, in: app), "the page session's page")
        FakeApp.expect(Self.anything("session-docs", in: app), "the page session's row, still on its machine")
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
