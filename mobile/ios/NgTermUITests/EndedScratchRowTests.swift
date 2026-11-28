import XCTest

/// A headless machine's ended sessions, on the fake core: `vault-01` (the app's `FakeEndedScratchWorld`).
///
/// The row of `kept`, which ended while its server scratch runs, says "Ended on vault-01" and is enabled; its context
/// menu has Attach, Rename session and End session, with no Duplicate session or Chat view; a tap opens the session on
/// its scratch. The row of `gone`, which ended with no scratch, stays inert. A real machine cannot give the first
/// state: the loss of its live-session server ends the scratch too.
internal final class EndedScratchRowTests: XCTestCase {
    private static let label = "vault-01"
    private static let ended = "Ended on vault-01"
    private static let longPress: TimeInterval = 1
    private static let offMenu = CGVector(dx: 0.5, dy: 0.9)

    @MainActor
    private static func endedRow(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == %@ AND label CONTAINS %@", "session-\(name)", ended))
            .firstMatch
    }

    @MainActor
    internal func testAnEndedRowWhoseScratchRunsOpensTheScratch() {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-ended-scratch"], for: self)
        openTheMachine(in: app)

        let kept = Self.endedRow("kept", in: app)
        FakeApp.expect(kept, "kept as ended")
        XCTAssertTrue(kept.isEnabled, "the ended row whose scratch runs is not enabled")
        FakeApp.attachScreen("ended-scratch-row")

        kept.press(forDuration: Self.longPress)
        FakeApp.expect(app.buttons["Attach"], "Attach in kept's context menu")
        XCTAssertTrue(app.buttons["Rename session…"].exists, "kept's context menu has no Rename session")
        XCTAssertTrue(app.buttons["End session"].exists, "kept's context menu has no End session")
        XCTAssertFalse(app.buttons["Duplicate session"].exists, "kept's context menu offers Duplicate session")
        let chatView = app.descendants(matching: .any)["session-chat-view"].firstMatch
        XCTAssertFalse(chatView.exists, "kept's context menu offers Chat view")
        FakeApp.attachScreen("ended-scratch-row-menu")
        closeMenu(in: app)

        kept.tap()
        let title = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'session-title' AND label CONTAINS %@", "kept"))
            .firstMatch
        FakeApp.expect(title, "the session view of kept")
        CatalogDriving.expectTerminal("the scratch", in: app) { $0.contains("S1 ready") }
        FakeApp.attachScreen("ended-scratch-open")
    }

    @MainActor
    internal func testAnEndedRowWithNoScratchStaysInert() {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-ended-scratch"], for: self)
        openTheMachine(in: app)

        let gone = Self.endedRow("gone", in: app)
        FakeApp.expect(gone, "gone as ended")
        CatalogDriving.expectAnInertMenu(of: gone, "the ended row with no scratch", in: app)
        FakeApp.attachScreen("ended-row-menu")
        closeMenu(in: app)
        CatalogDriving.expectATapOpensNothing(gone, of: "gone", in: app)
    }

    @MainActor
    private func openTheMachine(in app: XCUIApplication) {
        FakeApp.showMachines(in: app)
        FakeApp.expectRow(Self.label, reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-\(Self.label)"].firstMatch.tap()
    }

    // closes the menu that is up with a tap beside it
    @MainActor
    private func closeMenu(in app: XCUIApplication) {
        app.windows.firstMatch.coordinate(withNormalizedOffset: Self.offMenu).tap()
        FakeApp.expectGone(app.buttons["End session"], "the context menu", lasting: CatalogDriving.wait)
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
