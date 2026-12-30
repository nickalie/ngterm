import XCTest

/// Which pulls close the compose sheet over the keyboard: a probe for one run, not for main.
internal final class ComposePullProbe: XCTestCase {
    @MainActor
    private static func pull(
        _ app: XCUIApplication,
        by distance: CGFloat,
        at velocity: XCUIGestureVelocity,
        named name: String,
        hidesKeyboard: Bool
    ) -> String {
        let menu = app.buttons["session-menu"]
        FakeApp.expect(menu, "the session's More")
        menu.tap()
        let item = app.buttons["Compose text"]
        FakeApp.expect(item, "Compose text in More")
        item.tap()
        let area = app.textViews["compose-text"]
        FakeApp.expect(area, "the compose sheet's text")
        let keyboard = app.keyboards.firstMatch
        FakeApp.expect(keyboard, "the keyboard")
        if hidesKeyboard {
            app.keyboards.buttons["Hide keyboard"].firstMatch.tap()
            FakeApp.expectGone(keyboard, "the keyboard")
        }
        let isKeyboardUp = keyboard.exists
        let start = app.navigationBars["Text for work"].coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        start.press(
            forDuration: 0.05,
            thenDragTo: start.withOffset(CGVector(dx: 0, dy: distance)),
            withVelocity: velocity,
            thenHoldForDuration: 0
        )
        _ = XCTWaiter.wait(for: [XCTestExpectation(description: "a beat")], timeout: 3)
        let isClosed = !area.exists
        if !isClosed {
            app.buttons["compose-cancel"].tap()
            FakeApp.expectGone(area, "the compose sheet")
        }
        let state = isKeyboardUp ? "up" : "hidden"
        return "\(name) \(Int(distance)) pt, keyboard \(state): \(isClosed ? "closed" : "OPEN")"
    }

    @MainActor
    internal func testWhichPullsCloseTheSheet() {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-session"], for: self)
        FakeApp.showMachines(in: app)
        FakeApp.expectRow("split", reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-split"].firstMatch.tap()
        let row = app.descendants(matching: .any)["session-work"].firstMatch
        FakeApp.expect(row, "the session's row")
        row.tap()
        var lines: [String] = []
        for distance: CGFloat in [44, 100, 200, 400] {
            lines.append(Self.pull(app, by: distance, at: .fast, named: "fast", hidesKeyboard: false))
            lines.append(Self.pull(app, by: distance, at: .default, named: "default", hidesKeyboard: false))
        }
        lines.append(Self.pull(app, by: 44, at: .fast, named: "fast", hidesKeyboard: true))
        lines.append(Self.pull(app, by: 200, at: .default, named: "default", hidesKeyboard: true))
        XCTFail("PULLS " + lines.joined(separator: " | "))
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
