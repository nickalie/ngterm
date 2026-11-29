import XCTest

/// Show terminal from a chat, as the user does it, with a hardware keyboard and without one.
///
/// The fake core's `split` (`-ngterm-fake-session`), its session `work` on its first pane's chat (`-ngterm-fake-chat`):
/// that pane's terminal names it on its first line ("P1 ready") and echoes what it was typed on its second ("$ ls").
/// The simulator has the Mac's keyboard attached, so the app's terminals see a hardware keyboard, unless the app is
/// told to see none (`-ngterm-fake-no-hardware-keyboard`). With one, the terminal takes the keys with no soft keyboard
/// over it, so its grid has the whole height; with none, the soft keyboard goes from the prompt field to the terminal.
/// Either way the prompt's draft is there again on Show chat, with the focus; with no hardware keyboard, the soft
/// keyboard comes back to the prompt field without the terminal's extra keys.
internal final class ChatTerminalKeyboardTests: XCTestCase {
    private static let wait: TimeInterval = 15
    private static let noHardwareKeyboard = "-ngterm-fake-no-hardware-keyboard"
    private static let draft = "draft"
    // how many reads, a beat apart, the screen is watched for a soft keyboard that comes back
    private static let steadyReads = 8
    private static let beat: TimeInterval = 0.25
    // the most of the window's height a terminal with no keyboard over it leaves below itself (the home indicator's
    // margin); a soft keyboard takes a third of the height or more
    private static let footShare: CGFloat = 0.2
    // how far a frame's edge may lie past another's, in points, from rounding
    private static let slack: CGFloat = 1

    @MainActor
    private static func field(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["chat-prompt"].firstMatch
    }

    @MainActor
    private static func viewSwitch(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["session-view-switch"].firstMatch
    }

    // the terminal of the first pane
    @MainActor
    private static func terminal(in app: XCUIApplication) -> XCUIElement {
        app.textViews.matching(NSPredicate(format: "value CONTAINS 'P1 ready'")).firstMatch
    }

    // the terminal of the first pane, its prompt showing `typed` (VoiceOver's value of it)
    @MainActor
    private static func terminal(in app: XCUIApplication, typed: String) -> XCUIElement {
        let shows = NSPredicate(format: "value CONTAINS 'P1 ready' AND value CONTAINS %@", "$ \(typed)")
        return app.textViews.matching(shows).firstMatch
    }

    // waits until the first pane's terminal has the keyboard's focus
    @MainActor
    private static func expectTerminalFocus(in app: XCUIApplication, _ what: String) {
        let focused = NSPredicate(format: "value CONTAINS 'P1 ready' AND hasKeyboardFocus == true")
        FakeApp.expect(app.textViews.matching(focused).firstMatch, "the terminal's focus \(what)")
    }

    // waits until the prompt field holds the draft (its first letter a capital, as the field starts a sentence), with
    // the keyboard's focus
    @MainActor
    private static func expectDraft(in app: XCUIApplication, _ what: String) {
        let kept = NSPredicate(
            format: "identifier == 'chat-prompt' AND value ==[c] %@ AND hasKeyboardFocus == true",
            draft
        )
        FakeApp.expect(app.descendants(matching: .any).matching(kept).firstMatch, "the draft \(what)", lasting: wait)
    }

    // the soft keyboard's key for `letter`, small or a capital
    @MainActor
    private static func key(_ letter: Character, on keyboard: XCUIElement) -> XCUIElement {
        keyboard.keys.matching(NSPredicate(format: "label ==[c] %@", String(letter))).firstMatch
    }

    // taps `text` on the soft keyboard, a key at a time
    @MainActor
    private static func tap(_ text: String, on keyboard: XCUIElement) {
        for letter in text {
            key(letter, on: keyboard).tap()
        }
    }

    // types `text` on the hardware keyboard, a key at a time
    @MainActor
    private static func type(_ text: String, in app: XCUIApplication) {
        for letter in text {
            app.typeKey(String(letter), modifierFlags: [])
        }
    }

    // watches the screen, a beat apart, for a soft keyboard
    @MainActor
    private static func expectNoSoftKeyboard(in app: XCUIApplication, _ when: String) {
        for _ in 0..<steadyReads {
            XCTAssertEqual(app.keyboards.count, 0, "a soft keyboard came up \(when)")
            _ = XCTWaiter.wait(for: [XCTestExpectation(description: "a beat")], timeout: beat)
        }
    }

    // the frame of `element`, from the first read that completes
    @MainActor
    private static func frame(of element: XCUIElement, _ what: String) -> CGRect? {
        var frame: CGRect?
        ScreenRead.expect("no frame of \(what)", lasting: 0) {
            ScreenRead.shows(element) { snapshot in
                frame = snapshot.frame
                return true
            }
        }
        return frame
    }

    // the app on `work`'s session view, its first pane's chat open
    @MainActor
    private func openChat(_ arguments: [String]) -> XCUIApplication {
        let app = FakeApp.launch(
            withKey: true,
            arguments: ["-ngterm-fake-session", "-ngterm-fake-chat"] + arguments,
            for: self
        )
        FakeApp.showMachines(in: app)
        FakeApp.expectRow("split", reads: "Connected", in: app)
        app.descendants(matching: .any)["machine-row-split"].firstMatch.tap()
        let row = app.descendants(matching: .any)["session-work"].firstMatch
        FakeApp.expect(row, "work's row")
        row.tap()
        FakeApp.expect(Self.field(in: app), "the chat's prompt field")
        return app
    }

    // the screen and the frames that the test judged, kept with the test's result
    @MainActor
    private func keep(_ name: String, frames: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
        let note = XCTAttachment(string: frames)
        note.name = "\(name) frames"
        note.lifetime = .keepAlways
        add(note)
    }

    @MainActor
    internal func testShowTerminalWithAHardwareKeyboardTypesOnTheWholeHeightWithNoSoftKeyboard() {
        let app = openChat([])
        let prompt = NSPredicate(format: "identifier == 'chat-prompt' AND hasKeyboardFocus == true")
        FakeApp.expect(app.descendants(matching: .any).matching(prompt).firstMatch, "the prompt's focus, with no tap")
        Self.type(Self.draft, in: app)
        Self.expectDraft(in: app, "typed in the prompt field")
        let viewSwitch = Self.viewSwitch(in: app)
        viewSwitch.tap()
        Self.expectTerminalFocus(in: app, "after Show terminal")
        // before a key: a soft keyboard that the handover leaves open can go when the hardware keys come
        FakeApp.expectGone(app.keyboards.firstMatch, "the soft keyboard on the terminal after Show terminal")
        Self.expectNoSoftKeyboard(in: app, "on the terminal after Show terminal")
        let window = Self.frame(of: app.windows.firstMatch, "the window")
        let shown = Self.frame(of: Self.terminal(in: app), "the terminal")
        keep(
            "terminal after Show terminal, hardware keyboard",
            frames: "window \(String(describing: window)), terminal \(String(describing: shown))"
        )
        if let window, let shown {
            XCTAssertLessThanOrEqual(
                window.maxY - shown.maxY,
                window.height * Self.footShare,
                "the terminal \(shown) leaves the foot of the window \(window) empty, as for a soft keyboard"
            )
        }
        Self.type("ls", in: app)
        FakeApp.expect(Self.terminal(in: app, typed: "ls"), "the typing on the terminal, with no tap")
        Self.expectNoSoftKeyboard(in: app, "on the terminal after its typing")
        viewSwitch.tap()
        Self.expectDraft(in: app, "kept on Show chat, with none of the terminal's keys")
    }

    @MainActor
    internal func testShowTerminalWithNoHardwareKeyboardMovesTheSoftKeyboardToTheTerminal() throws {
        let app = openChat([Self.noHardwareKeyboard])
        let field = Self.field(in: app)
        field.tap()
        guard let keyboard = try SoftKeyboard.shown(in: app, lasting: Self.wait) else {
            return
        }
        SoftKeyboard.closeIntroduction(in: app, lasting: Self.wait)
        Self.tap(Self.draft, on: keyboard)
        Self.expectDraft(in: app, "typed in the prompt field")
        let viewSwitch = Self.viewSwitch(in: app)
        viewSwitch.tap()
        Self.expectTerminalFocus(in: app, "after Show terminal")
        let shownOnTerminal: XCUIElement?
        do {
            shownOnTerminal = try SoftKeyboard.shown(in: app, lasting: Self.wait)
        } catch is XCTSkip {
            XCTFail("no soft keyboard on the terminal after Show terminal, though the prompt field had one")
            return
        }
        guard let onTerminal = shownOnTerminal else {
            return
        }
        FakeApp.expect(app.descendants(matching: .any)["extra-key-escape"], "the extra keys over the soft keyboard")
        Self.tap("ls", on: onTerminal)
        let terminal = Self.terminal(in: app, typed: "ls")
        FakeApp.expect(terminal, "the soft keyboard's typing on the terminal")
        let keys = Self.frame(of: onTerminal, "the soft keyboard")
        let shown = Self.frame(of: terminal, "the terminal")
        keep(
            "terminal after Show terminal, no hardware keyboard",
            frames: "soft keyboard \(String(describing: keys)), terminal \(String(describing: shown))"
        )
        if let keys, let shown {
            XCTAssertLessThanOrEqual(
                shown.maxY,
                keys.minY + Self.slack,
                "the terminal \(shown) goes under the soft keyboard \(keys)"
            )
        }
        viewSwitch.tap()
        Self.expectDraft(in: app, "kept on Show chat, with none of the terminal's keys")
        FakeApp.expectGone(
            app.descendants(matching: .any)["extra-key-escape"],
            "the terminal's extra keys after Show chat",
            lasting: Self.wait
        )
        let shownOnChat: XCUIElement?
        do {
            shownOnChat = try SoftKeyboard.shown(in: app, lasting: Self.wait)
        } catch is XCTSkip {
            XCTFail("no soft keyboard on the chat prompt after Show chat, though the terminal had one")
            return
        }
        guard let onChat = shownOnChat else {
            return
        }
        keep(
            "chat after Show chat, no hardware keyboard",
            frames: "soft keyboard \(String(describing: Self.frame(of: onChat, "the soft keyboard on the chat")))"
        )
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
