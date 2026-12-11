import XCTest

/// Settings' Agent chat view turned off and on again while a session shows its agent's chat.
///
/// The session is the app's `FakeChatWorld` on the fake core's `split`. Off, the session's More has no Chat view and
/// the pane shows its terminal with no view switch. On again, Chat view and the chat come back with the catch-up, and
/// the session's More still turns the chat off for that session alone. That choice holds through the setting going
/// off and on again. Each open of the session must show no reconnecting strip or panel. A phone closes the session to
/// go to Settings, so this watch cannot see a link that drops and comes back while the session is closed.
internal final class ChatViewSettingTests: XCTestCase {
    // how many reads, a beat apart, a view that should stay away is watched for
    private static let steadyReads = 12
    private static let beat: TimeInterval = 0.25
    // how many swipes Settings' Agent chat view may take to come into view
    private static let swipes = 12
    // where a tap beside an open menu closes it: below the menu and above the soft keyboard, which the chat's prompt
    // opens
    private static let offMenu = CGVector(dx: 0.5, dy: 0.45)
    private static let catchUp = "The guide is in docs/install.md."

    @MainActor
    private static func chat(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["chat"].firstMatch
    }

    @MainActor
    private static func chatView(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["session-chat-view"].firstMatch
    }

    @MainActor
    private static func terminal(in app: XCUIApplication) -> XCUIElement {
        app.textViews.matching(NSPredicate(format: "value CONTAINS 'P1 ready'")).firstMatch
    }

    // opens `work` from the machine's sessions: a phone first goes back to the machines; a tablet shows them beside
    @MainActor
    private static func openSession(in app: XCUIApplication) {
        let row = app.descendants(matching: .any)["session-work"].firstMatch
        if !row.exists {
            backToMachines(in: app)
            FakeApp.expectRow("split", reads: "Connected", in: app)
            app.descendants(matching: .any)["machine-row-split"].firstMatch.tap()
        }
        FakeApp.expect(row, "the session's row")
        row.tap()
        FakeApp.expect(app.buttons["session-menu"], "the session's More")
    }

    @MainActor
    private static func backToMachines(in app: XCUIApplication) {
        let add = app.buttons["add-machine"]
        let show = app.buttons["Show machines"]
        for _ in 0..<2 where !add.exists && !show.exists {
            app.navigationBars.buttons.element(boundBy: 0).tap()
        }
        FakeApp.showMachines(in: app)
    }

    // Settings' Agent chat view flipped to `value` ("0" or "1"), and Settings closed
    @MainActor
    private static func setAgentChat(to value: String, in app: XCUIApplication) {
        backToMachines(in: app)
        app.buttons["settings"].tap()
        FakeApp.expect(app.navigationBars["Settings"], "Settings")
        let setting = app.switches["agent-chat"]
        FormScroll.scroll(to: setting, in: app.collectionViews["settings-form"], swipes: swipes)
        FormScroll.flip(setting, to: value)
        XCTAssertEqual(setting.value as? String, value, "Agent chat view set to \(value)")
        app.buttons["settings-done"].tap()
        FakeApp.expectGone(app.navigationBars["Settings"], "Settings")
    }

    // waits for `element` as FakeApp.expect does, and fails when any read of the wait shows the reconnecting strip
    @MainActor
    private static func expectWithNoReconnect(_ element: XCUIElement, _ what: String, in app: XCUIApplication) {
        let strip = FakeApp.element(containing: "Reconnecting to", in: app)
        let panel = FakeApp.element(containing: "Reconnecting…", in: app)
        var reconnected = false
        ScreenRead.expect("no \(what)", lasting: 0) {
            if ScreenRead.reading(strip) == .shown || ScreenRead.reading(panel) == .shown {
                reconnected = true
                return .holds
            }
            return ScreenRead.isShown(element)
        }
        XCTAssertFalse(reconnected, "the session reconnected before \(what)")
    }

    // opens the session's More, asserts its Chat view is there or not as `offered` (checked as `checked`), keeps the
    // screen as `shot` and closes the menu
    @MainActor
    private static func expectMore(
        offersChatView offered: Bool,
        shot: String,
        in app: XCUIApplication,
        checked: Bool = true
    ) {
        app.buttons["session-menu"].tap()
        FakeApp.expect(app.buttons["session-end"], "the session's More")
        XCTAssertEqual(chatView(in: app).exists, offered, "Chat view in the session's More")
        if offered {
            XCTAssertEqual(chatView(in: app).isSelected, checked, "Chat view checked")
        }
        FakeApp.attachScreen(shot)
        app.windows.firstMatch.coordinate(withNormalizedOffset: offMenu).tap()
        FakeApp.expectGone(app.buttons["session-end"], "the session's More")
    }

    @MainActor
    internal func testTheSettingOffTakesTheChatAndItsItemAwayAndOnBringsThemBack() {
        let app = FakeApp.launch(withKey: true, arguments: ["-ngterm-fake-session", "-ngterm-fake-chat"], for: self)
        FakeApp.showMachines(in: app)
        Self.openSession(in: app)
        let chat = Self.chat(in: app)
        FakeApp.expect(chat, "the first pane's chat")
        FakeApp.expect(FakeApp.element(containing: Self.catchUp, in: app), "the catch-up's reply")
        Self.expectMore(offersChatView: true, shot: "menu-setting-on", in: app)

        Self.setAgentChat(to: "0", in: app)
        Self.openSession(in: app)
        Self.expectWithNoReconnect(Self.terminal(in: app), "the first pane's terminal", in: app)
        let steady = Self.beat * Double(Self.steadyReads)
        XCTAssertFalse(chat.waitForExistence(timeout: steady), "the pane showed a chat with the setting off")
        XCTAssertFalse(app.buttons["session-view-switch"].exists, "the bar has a view switch with the setting off")
        Self.expectMore(offersChatView: false, shot: "menu-setting-off", in: app)

        Self.setAgentChat(to: "1", in: app)
        Self.openSession(in: app)
        Self.expectWithNoReconnect(chat, "the chat with the setting on again", in: app)
        let reply = FakeApp.element(containing: Self.catchUp, in: app)
        Self.expectWithNoReconnect(reply, "the catch-up's reply again", in: app)

        // the session's own More turns its chat off, and Settings stays on
        app.buttons["session-menu"].tap()
        let toggle = Self.chatView(in: app)
        FakeApp.expect(toggle, "Chat view in the session's More")
        toggle.tap()
        FakeApp.expectGone(chat, "the chat with the session's Chat view off")
        FakeApp.expect(Self.terminal(in: app), "the first pane's terminal")
        Self.backToMachines(in: app)
        app.buttons["settings"].tap()
        let setting = app.switches["agent-chat"]
        FormScroll.scroll(to: setting, in: app.collectionViews["settings-form"], swipes: Self.swipes)
        XCTAssertEqual(setting.value as? String, "1", "Agent chat view stayed on")
        app.buttons["settings-done"].tap()
        FakeApp.expectGone(app.navigationBars["Settings"], "Settings")

        // the session's own choice holds through the setting going off and on again
        Self.setAgentChat(to: "0", in: app)
        Self.setAgentChat(to: "1", in: app)
        Self.openSession(in: app)
        Self.expectWithNoReconnect(Self.terminal(in: app), "the first pane's terminal again", in: app)
        XCTAssertFalse(chat.waitForExistence(timeout: steady), "the session's own Chat view off was lost")
        Self.expectMore(offersChatView: true, shot: "menu-session-off", in: app, checked: false)
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
