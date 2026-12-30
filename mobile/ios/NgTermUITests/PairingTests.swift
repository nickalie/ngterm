import XCTest

/// Add machine by a pairing code on the fake core: a camera the user refused, the code pasted, the host key's question,
/// a sign-in, the digits, and the machine paired with its session; each page audited.
internal final class PairingTests: XCTestCase {
    @MainActor
    internal func testAPastedCodePairsTheMachineAndShowsItsSessions() throws {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-pairing"], for: self)
        FakeApp.showMachines(in: app)
        app.buttons["add-machine"].tap()
        let page = app.scrollViews["pairing-page"]
        FakeApp.expect(page, "the page that takes a code")
        try FakeApp.auditSheet(app, page: page)

        let scan = app.buttons["pairing-scan"]
        FormScroll.scroll(to: scan, in: page, swipes: FakeApp.pageSwipes)
        scan.tap()
        FakeApp.expect(FakeApp.element(containing: "ngterm may not use the camera.", in: app), "the refused camera")
        XCTAssertTrue(app.buttons["pairing-camera-settings"].exists)

        let paste = app.buttons["pairing-paste"]
        FormScroll.scroll(to: paste, in: page, swipes: FakeApp.pageSwipes)
        paste.tap()
        let trust = app.buttons["trust-host-key"]
        FakeApp.expect(trust, "the host key's question")
        XCTAssertTrue(FakeApp.element(containing: "The pairing code names this key.", in: app).exists)
        trust.tap()

        let digits = app.staticTexts["pairing-digits"]
        FakeApp.expect(digits, "the digits")
        XCTAssertEqual(digits.label, "Digits 4 0 2 7 1 8", "VoiceOver says each digit")
        try FakeApp.auditSheet(app, page: page)
        FakeApp.cue("pairing-confirmed")

        FakeApp.expect(FakeApp.element(containing: "Paired with build-02", in: app), "the machine paired")
        try FakeApp.auditSheet(app, page: page)
        app.buttons["pairing-way-on"].tap()
        FakeApp.expect(app.navigationBars["build-02"], "the machine's sessions")
        FakeApp.expectGone(page, "the pairing")
    }

    @MainActor
    internal func testCancelTakesAnotherCodeAndCloseLeavesNoMachine() {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-pairing"], for: self)
        FakeApp.showMachines(in: app)
        app.buttons["add-machine"].tap()
        let page = app.scrollViews["pairing-page"]
        let paste = app.buttons["pairing-paste"]
        FakeApp.expect(paste, "Paste the code")
        FormScroll.scroll(to: paste, in: page, swipes: FakeApp.pageSwipes)
        paste.tap()
        let trust = app.buttons["trust-host-key"]
        FakeApp.expect(trust, "the host key's question")
        trust.tap()
        let cancel = app.buttons["pairing-cancel"]
        FakeApp.expect(cancel, "Cancel")
        cancel.tap()
        FakeApp.expect(paste, "Paste the code, again")
        app.buttons["pairing-close"].tap()
        FakeApp.expectGone(page, "the pairing")
        XCTAssertFalse(app.descendants(matching: .any)["machine-row-build-02"].exists)
    }

    @MainActor
    internal func testDontConnectAtTheSignInTakesAnotherCode() throws {
        let arguments = ["-ngterm-fake-pairing", "-ngterm-fake-pairing-sign-in"]
        let app = FakeApp.launch(withKey: true, arguments: arguments, for: self)
        FakeApp.showMachines(in: app)
        app.buttons["add-machine"].tap()
        let paste = app.buttons["pairing-paste"]
        FakeApp.expect(paste, "Paste the code")
        FormScroll.scroll(to: paste, in: app.scrollViews["pairing-page"], swipes: FakeApp.pageSwipes)
        paste.tap()
        let trust = app.buttons["trust-host-key"]
        FakeApp.expect(trust, "the host key's question")
        trust.tap()
        let cancel = app.buttons["cancel-sign-in"]
        FakeApp.expect(cancel, "the sign-in in the pairing's place")
        XCTAssertTrue(app.buttons["open-sign-in"].exists)
        try FakeApp.auditSheet(app)
        cancel.tap()
        FakeApp.expect(paste, "Paste the code, again")
        FakeApp.expectGone(cancel, "the sign-in")
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
