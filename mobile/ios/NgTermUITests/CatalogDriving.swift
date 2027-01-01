import XCTest

/// The steps of ``CatalogOnAMachineTests`` on the app's screens: sign in, the machine, a session, its rows, their
/// context menus and Rename session.
internal enum CatalogDriving {
    /// The machine's label, which its rows' "Ended on" names.
    internal static let label = "qa-cat-mac"
    /// How long the machine may take to answer.
    internal static let wait: TimeInterval = 60
    // how long a view that should not come is watched for
    private static let steady: TimeInterval = 3
    // how long a press on a row holds to bring up its context menu
    private static let longPress: TimeInterval = 1
    private static let offerWait: TimeInterval = 10
    // how often the list is moved to find a row it has not drawn
    private static let swipes = 3
    // how many Backs lead from a session to its machine's list on a phone, at most
    private static let backs = 2
    private static let tries = 3
    private static let focusWait: TimeInterval = 5

    /// The row whose name is `name`.
    @MainActor
    internal static func row(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["session-\(name)"].firstMatch
    }

    /// The first session row whose text holds `text` (a row reads its name and its line as one label).
    @MainActor
    internal static func row(saying text: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH 'session-' AND label CONTAINS %@", text))
            .firstMatch
    }

    /// The live list's banner when its text holds `text`.
    @MainActor
    internal static func banner(saying text: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'sessions-catalog' AND label CONTAINS %@", text))
            .firstMatch
    }

    /// The live list's banner, whatever it says.
    @MainActor
    internal static func anyBanner(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["sessions-catalog"].firstMatch
    }

    /// Waits until `element` shows in the sessions list; the list is then moved, as it draws only the rows on screen.
    @MainActor
    internal static func expectInList(_ element: XCUIElement, _ what: String, in app: XCUIApplication) {
        if ScreenRead.Wait(lasting: wait).poll(until: { ScreenRead.isShown(element) }).held {
            return
        }
        let list = app.collectionViews["sessions"]
        // down the list, then back past its top
        for isUp in [true, false] {
            for _ in 0..<swipes {
                if isUp {
                    list.swipeUp()
                } else {
                    list.swipeDown()
                }
                if ScreenRead.now({ ScreenRead.isShown(element) }) == .holds {
                    return
                }
            }
        }
        FakeApp.attachScreen("no \(what)")
        XCTFail("the list never showed \(what)")
    }

    /// A tap on the inert row `row` of the session `name` opens nothing: no view of it comes, and the list stays.
    @MainActor
    internal static func expectATapOpensNothing(_ row: XCUIElement, of name: String, in app: XCUIApplication) {
        let what = "the row \(name)"
        row.tap()
        // an iPad shows another session beside the list: only this one's title counts
        let title = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'session-title' AND label CONTAINS %@", name))
            .firstMatch
        let opened = ScreenRead.Wait(lasting: steady).poll { ScreenRead.isShown(title) }
        XCTAssertFalse(opened.held, "a tap on \(what) opened a session")
        XCTAssertEqual(ScreenRead.now { ScreenRead.isShown(row) }, .holds, "the list went away after a tap on \(what)")
    }

    /// The context menu of the inert row `row` offers Rename session and End session only.
    ///
    /// It has no Attach, Duplicate or Chat view, and it is left open.
    @MainActor
    internal static func expectAnInertMenu(of row: XCUIElement, _ what: String, in app: XCUIApplication) {
        row.press(forDuration: longPress)
        FakeApp.expect(app.buttons["Rename session…"], "Rename session in \(what)'s context menu")
        XCTAssertTrue(app.buttons["End session"].exists, "\(what)'s context menu has no End session")
        for item in ["Attach", "Duplicate session"] {
            XCTAssertFalse(app.buttons[item].exists, "\(what)'s context menu offers \(item)")
        }
        let chatView = app.descendants(matching: .any)["session-chat-view"].firstMatch
        XCTAssertFalse(chatView.exists, "\(what)'s context menu offers Chat view")
    }

    /// A tap on the page row `row` opens its page, whose bar's Close leaves it: the row stays on the machine's list.
    @MainActor
    internal static func expectATapOpensThePage(_ row: XCUIElement, of name: String, in app: XCUIApplication) {
        row.tap()
        let bar = app.descendants(matching: .any)["page-bar"].firstMatch
        FakeApp.expect(bar, "the page of \(name)", lasting: wait)
        FakeApp.expect(app.webViews.firstMatch, "the content of \(name)", lasting: wait)
        FakeApp.attachScreen("page-\(name)")
        app.buttons["page-close"].tap()
        FakeApp.expectGone(bar, "the page of \(name)", lasting: wait)
        backToTheList(in: app)
        expectInList(row, "the row \(name) after its page", in: app)
    }

    /// The context menu of the page row `row` offers Attach, Rename session and End session, and is left open.
    @MainActor
    internal static func expectAPageMenu(of row: XCUIElement, _ what: String, in app: XCUIApplication) {
        row.press(forDuration: longPress)
        FakeApp.expect(app.buttons["Rename session…"], "Rename session in \(what)'s context menu")
        XCTAssertTrue(app.buttons["Attach"].exists, "\(what)'s context menu has no Attach")
        XCTAssertTrue(app.buttons["End session"].exists, "\(what)'s context menu has no End session")
        XCTAssertFalse(app.buttons["Duplicate session"].exists, "\(what)'s context menu offers Duplicate session")
    }

    /// Opens Rename session from the open context menu, and finds Rename off for the same name and a blank one.
    ///
    /// The field starts from `name`, the session's own, and is left blank.
    @MainActor
    internal static func openRenameAndClear(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons["Rename session…"].tap()
        let field = app.textFields["rename-session-name"]
        FakeApp.expect(field, "the Rename session sheet")
        let rename = app.buttons["rename-session"]
        XCTAssertEqual(field.value as? String, name, "the sheet does not start from the session's name")
        XCTAssertFalse(rename.isEnabled, "Rename takes a tap for the same name")
        clear(field)
        XCTAssertFalse(rename.isEnabled, "Rename takes a tap for a blank name")
        return field
    }

    // deletes what `field` holds once it has the keyboard, again for keys lost while the iPad's keyboard comes up
    @MainActor
    private static func clear(_ field: XCUIElement) {
        field.tap()
        let hasKeyboard = NSPredicate(format: "hasKeyboardFocus == true")
        let focused = ScreenRead.step(lasting: focusWait).poll { ScreenRead.shows(field, matching: hasKeyboard) }
        XCTAssertTrue(focused.held, "the Rename session field never took the keyboard")
        // an empty field reads as its placeholder
        let placeholder = field.placeholderValue ?? ""
        var held = field.value as? String ?? ""
        for _ in 0..<tries where !held.isEmpty && held != placeholder {
            field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: held.count))
            held = field.value as? String ?? ""
        }
        XCTAssertTrue(held.isEmpty || held == placeholder, "the Rename session field still holds \(held)")
    }

    /// Renames the row `from` to `to` through its context menu and the sheet, and waits until the list shows `to`.
    @MainActor
    internal static func rename(_ from: String, to newName: String, in app: XCUIApplication) {
        let source = row(from, in: app)
        expectInList(source, "the row \(from)", in: app)
        source.press(forDuration: longPress)
        let field = openRenameAndClear(from, in: app)
        field.typeText(newName)
        let rename = app.buttons["rename-session"]
        XCTAssertTrue(rename.isEnabled, "Rename takes no tap for a new name")
        FakeApp.attachScreen("rename-\(from)")
        rename.tap()
        FakeApp.expectGone(field, "the Rename session sheet", lasting: wait)
        expectInList(row(newName, in: app), "the row \(newName)", in: app)
    }

    /// The welcome's Import a key, with the machine's key and its passphrase, to its public half, then Done.
    @MainActor
    internal static func signIn(with machine: E2EMachine, in app: XCUIApplication) {
        let start = app.buttons["import-key"]
        FakeApp.expect(start, "the welcome's Import a key: is the install fresh?")
        start.tap()
        let field = app.textViews["private-key"]
        FakeApp.expect(field, "the private key's field")
        field.tap()
        field.typeText(machine.key.trimmingCharacters(in: .whitespacesAndNewlines))
        let passphrase = app.secureTextFields["passphrase"]
        passphrase.tap()
        passphrase.typeText(machine.passphrase + "\n")
        app.buttons["import-key-action"].tap()
        let page = app.descendants(matching: .any)["public-key-page"].firstMatch
        FakeApp.expect(page, "the imported key's public half")
        let done = app.buttons["key-done"]
        FakeApp.expect(done, "the public key page's Done")
        let closed = LogsPage.tap(
            done,
            until: { ScreenRead.isGone(page) },
            in: app,
            "the public key page stayed after Done"
        )
        LogsPage.closeLateOffer(unless: closed, in: app)
    }

    /// The machine through the form, its host key trusted, connected.
    @MainActor
    internal static func addMachine(_ machine: E2EMachine, in app: XCUIApplication) {
        FakeApp.showMachines(in: app)
        FakeApp.openMachineForm(in: app)
        E2EMachine.fill("machine-label", with: label, in: app)
        E2EMachine.fill("machine-host", with: machine.host, in: app)
        E2EMachine.fill("machine-port", with: machine.port, in: app)
        E2EMachine.fill("machine-user", with: machine.user, in: app)
        app.buttons["machine-save"].tap()
        let trust = app.buttons["trust-host-key"]
        FakeApp.expect(trust, "the host key sheet")
        trust.tap()
        let row = NSPredicate(format: "identifier == %@ AND label CONTAINS 'Connected'", "machine-row-\(label)")
        let connected = app.descendants(matching: .any).matching(row).firstMatch
        FakeApp.expect(connected, "Connected on the machine's row", lasting: wait)
    }

    /// The machine's sessions list, from the machines.
    @MainActor
    internal static func openTheMachine(in app: XCUIApplication) {
        app.descendants(matching: .any)["machine-row-\(label)"].firstMatch.tap()
        FakeApp.expect(app.buttons["new-session"], "New session")
    }

    /// New named session `name` from the open sessions list, landing in its terminal, which shows a prompt; the first
    /// attach asks about notifying: not now.
    @MainActor
    internal static func openANewSession(_ name: String, in app: XCUIApplication) {
        let new = app.buttons["new-session"]
        FakeApp.expect(new, "New session")
        let named = app.buttons["new-named-session"]
        // a press that lands while the list still moves opens no menu
        for _ in 0..<swipes where !named.waitForExistence(timeout: longPress) {
            new.press(forDuration: longPress)
        }
        FakeApp.expect(named, "New named session in the button's menu")
        named.tap()
        let field = app.textFields["session-name"]
        FakeApp.expect(field, "the New session sheet")
        field.tap()
        field.typeText(name)
        app.buttons["create-session"].tap()
        let later = app.buttons["notifications-later"]
        if later.waitForExistence(timeout: offerWait) {
            later.tap()
        }
        let title = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'session-title' AND label CONTAINS %@", name))
            .firstMatch
        FakeApp.expect(title, "the session view of \(name)")
        expectTerminal("a prompt", in: app) { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    }

    /// Types `lines` at the open session's shell.
    @MainActor
    internal static func type(_ lines: [String], in app: XCUIApplication) {
        let terminal = app.textViews.firstMatch
        FakeApp.expect(terminal, "the session's terminal")
        terminal.tap()
        app.typeText(lines.map { $0 + "\n" }.joined())
    }

    /// Waits until the open session's screen satisfies `done`.
    @MainActor
    internal static func expectTerminal(_ what: String, in app: XCUIApplication, _ done: @escaping (String) -> Bool) {
        let terminal = app.textViews.firstMatch
        ScreenRead.expect("the terminal never showed \(what)", lasting: wait) {
            ScreenRead.shows(terminal) { snapshot in done((snapshot.value as? String) ?? "") }
        }
    }

    /// From the open session to its machine's sessions list: a phone goes back; an iPad shows the list beside it.
    @MainActor
    internal static func backToTheList(in app: XCUIApplication) {
        let new = app.buttons["new-session"]
        for _ in 0..<backs where ScreenRead.now({ ScreenRead.isShown(new) }) != .holds {
            app.navigationBars.buttons.element(boundBy: 0).tap()
        }
        FakeApp.expect(new, "the machine's sessions list")
    }
}
