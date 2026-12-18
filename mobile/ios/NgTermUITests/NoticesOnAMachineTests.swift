import XCTest

/// The pane's notices, its lead cover and the machine's list on a real machine, through the app's real core
/// (mobile/android's `PaneLinkDroppedE2eTest`, `SessionGoneOnMachineE2eTest`, `SessionClosedOnOriginE2eTest`,
/// `LeadCoverTapE2eTest`, `SessionsTopLevelE2eTest` and `ChatActivePanesE2eTest`).
///
/// From a fresh install a person imports their key, adds the machine and opens a named session; the session's own
/// shell then does on the machine what each test needs: it cuts the phone's link (it kills the machine's private
/// sshd, which only the app uses, with its connections, and starts it again a while later, so the app's reconnects are
/// refused meanwhile), kills its session server, closes its session, splits it, makes
/// sessions in and out of a workspace, or starts the mobile e2e's stand-in Claude Code (`e2e-claude`) and sets the
/// panes' status. A printed marker is split in the typed line (`ar""med`), so only the shell's output shows it whole.
///
/// The machine is a private `ngterm-headless` behind a private, unprivileged `sshd` on the Mac's 127.0.0.1:
/// `scripts/test-ios-e2e.sh` starts it, installs the app anew and hands the machine to the test through the test
/// runner's environment. Without a machine the test is skipped.
internal final class NoticesOnAMachineTests: XCTestCase {
    private static let wait: TimeInterval = 60
    private static let label = "qa-nt-mac"
    // past the time the app takes to show that the shell's script is armed
    private static let armDelay = 3
    // long enough that the refused reconnects' waits (1, 2, 4, 8, 16 s) grow to 30 s
    private static let cutFor = 40
    // well inside the about 20 s left of the app's own 30 s wait when the test taps
    private static let retryNowWait: TimeInterval = 12
    // past the time the app takes to show the agent's chat
    private static let activeAfter = 25
    // past the time the split pane's status takes to reach the app
    private static let splitSettle = 5
    // short drags of the sessions list, so that the heading over the row stays in view
    private static let reveals = 2
    private static let revealWait: TimeInterval = 3
    private static let revealStep: CGFloat = 150
    private static let dragPress: TimeInterval = 0.05
    private static let dragHold: TimeInterval = 0.3

    // MARK: the notices

    @MainActor
    internal func testADroppedLinkShowsTheReconnectPanelAndATapOnItRetriesNow() throws {
        let app = try openANewSession("qa-nt-drop")
        type(
            "d=$(cd $HOME/../sshd && pwd -P); sp=$(cat $d/sshd.pid); "
                + "for s in $(command -v sshd) /usr/sbin/sshd /usr/local/sbin/sshd /usr/bin/sshd; "
                + "do [ -x $s ] && break; done; (sleep \(Self.armDelay); "
                + "kill -9 $(for c in $(pgrep -P $sp); do pgrep -P $c; echo $c; done) $sp; sleep \(Self.cutFor); "
                + "env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin $s -D -f $d/sshd_config -E $d/sshd.log "
                + "</dev/null >/dev/null 2>&1 &) & "
                + "echo cut-ar\"\"med",
            in: app
        )
        expectTerminal("cut-armed", in: app)
        let armed = Date()
        let panel = app.descendants(matching: .any)["remote-pane-notice"].firstMatch
        FakeApp.expect(panel, "the reconnecting panel", lasting: Self.wait)
        FakeApp.expect(FakeApp.element(containing: "Connection to \(Self.label) lost", in: app), "the panel's title")
        FakeApp.expect(FakeApp.element(containing: "tap to retry now", in: app), "the panel's hint")
        FakeApp.expect(FakeApp.element(containing: "ssh: ", in: app), "ssh's reason")
        shot("01-link-lost")
        XCTAssertTrue(terminalText(in: app).contains("cut-armed"), "the last screen went under the panel")

        // past the cut: the app's next own retry is far off, so only the tap brings the pane back soon
        let free = armed.addingTimeInterval(TimeInterval(Self.armDelay + Self.cutFor + 2))
        _ = XCTWaiter.wait(for: [XCTestExpectation(description: "the cut")], timeout: max(free.timeIntervalSinceNow, 0))
        XCTAssertTrue(panel.exists, "the pane came back on its own before the tap")
        shot("02-link-lost-waiting")
        let tapped = Date()
        panel.tap()
        shot("03-link-tapped")
        let attaching = app.staticTexts["Attaching"]
        ScreenRead.expect("the pane never came back after a tap on the panel", lasting: Self.wait) {
            let covers = [ScreenRead.isGone(panel), ScreenRead.isGone(attaching)]
            if covers.contains(.failed) {
                return .failed
            }
            return ScreenRead.Answer(covers == [.holds, .holds] && terminalText(in: app).contains("cut-armed"))
        }
        let took = Date().timeIntervalSince(tapped)
        XCTAssertLessThan(took, Self.retryNowWait, "a tap on the panel brought the pane back only after \(took) s")
        type("echo back-$((40 + 2))", in: app)
        expectTerminal("back-42", in: app)
        shot("03-link-back-live")
    }

    @MainActor
    internal func testASessionGoneWithNoEndedShowsTheEndedPanelAndCloseClosesIt() throws {
        let name = "qa-nt-gone"
        let app = try openANewSession(name)
        type(
            "p=$$; name() { basename \"$(ps -o comm= -p \"$1\")\"; }; "
                + "while [ \"$p\" -gt 1 ] && [ \"$(name \"$p\")\" != ngterm-session ]; do "
                + "p=$(ps -o ppid= -p $p | tr -d ' '); done; if [ \"$p\" -gt 1 ]; then "
                + "(sleep \(Self.armDelay); kill -9 $p) >/dev/null 2>&1 & echo kill-ar\"\"med; "
                + "else echo no-ser\"\"ver; fi",
            in: app
        )
        expectTerminal("kill-armed or no-server", in: app) { $0.contains("kill-armed") || $0.contains("no-server") }
        XCTAssertFalse(terminalText(in: app).contains("no-server"), "no session server above the shell")
        let ended = FakeApp.element(containing: "\(name) on \(Self.label) ended", in: app)
        let exited = FakeApp.element(containing: "The program exited", in: app)
        let gone = FakeApp.element(containing: "\(name) is gone", in: app)
        var seen: [String] = []
        ScreenRead.expect("no ended panel", lasting: Self.wait) {
            if exited.exists { seen.append("exited") }
            if gone.exists { seen.append("gone") }
            return ScreenRead.isShown(ended)
        }
        shot("04-session-gone-ended")
        XCTAssertEqual(seen, [], "shown on the way")
        XCTAssertTrue(terminalText(in: app).contains("kill-armed"), "the last screen went under the panel")
        let close = app.buttons["Close"]
        FakeApp.expect(close, "the ended panel's Close")
        close.tap()
        FakeApp.expectGone(app.descendants(matching: .any)["session-title"].firstMatch, "the session view")
        shot("05-session-gone-closed")
    }

    @MainActor
    internal func testASessionClosedOnItsMachineClosesWithNoWord() throws {
        let name = "qa-nt-closed"
        let app = try openANewSession(name)
        type(
            "(sleep \(Self.armDelay); ngtermctl session close --target \"$NGTERM_SESSION_ID\") >/dev/null 2>&1 & "
                + "echo close-ar\"\"med",
            in: app
        )
        expectTerminal("close-armed", in: app)
        let title = app.descendants(matching: .any)["session-title"].firstMatch
        let words = ["The program exited", "Exit code 1", "\(name) is gone", "\(name) on \(Self.label) ended"]
        var seen: [String] = []
        ScreenRead.expect("the session view stayed", lasting: Self.wait) {
            seen += words.filter { FakeApp.element(containing: $0, in: app).exists }
            return ScreenRead.isGone(title)
        }
        XCTAssertEqual(seen, [], "shown on the way out")
        FakeApp.expectGone(app.descendants(matching: .any)["session-\(name)"].firstMatch, "the closed session's row")
        shot("06-closed-on-origin")
    }

    // MARK: the lead cover

    @MainActor
    internal func testATapOnTheFollowerCoverTakesControl() throws {
        let app = try openANewSession("qa-nt-lead")
        type("ngtermctl session split on --target \"$NGTERM_SESSION_ID\" >/dev/null; echo split-ma\"\"de", in: app)
        expectTerminal("split-made", in: app)
        let second = app.buttons["pane-2"]
        FakeApp.expect(second, "the split pane's tab", lasting: Self.wait)
        second.tap()
        let driving = app.staticTexts["Another device is driving this pane"]
        FakeApp.expect(driving, "the follower cover", lasting: Self.wait)
        shot("07-lead-cover-follower")
        driving.tap()
        FakeApp.expectGone(driving, "the follower cover, after a tap on its words")
        FakeApp.expectGone(app.staticTexts["Taking control"], "Taking control")
        type("echo led-$((40 + 2))", in: app)
        expectTerminal("led-42", in: app)
        shot("08-lead-cover-taken")
    }

    // MARK: the machine's list

    @MainActor
    internal func testTheMachinesListShowsAttachedThenTopLevelThenTheRest() throws {
        let name = "qa-nt-list"
        let app = try openANewSession(name)
        type(
            "ngtermctl session new --no-select --workspace-name qa-nt-space --create-workspace --name qa-nt-ws "
                + ">/dev/null; ngtermctl session new --no-select --workspace root --name qa-nt-top >/dev/null; "
                + "echo sessions-ma\"\"de",
            in: app
        )
        expectTerminal("sessions-made", in: app)
        let rows = [name, "qa-nt-top", "qa-nt-ws"].map { app.descendants(matching: .any)["session-\($0)"].firstMatch }
        if !rows[1].exists {
            let back = app.buttons["BackButton"].firstMatch
            if back.exists {
                back.tap()
            }
        }
        for row in rows.prefix(2) {
            FakeApp.expect(row, "the row of \(row.identifier)", lasting: Self.wait)
        }
        let headings = ["Attached", "Top-level sessions", "On \(Self.label)"].map { heading in
            app.descendants(matching: .any).matching(NSPredicate(format: "label ==[c] %@", heading)).firstMatch
        }
        for heading in headings {
            FakeApp.expect(heading, "the heading \(heading.label)")
        }
        let order = [headings[0], rows[0], headings[1], rows[1], headings[2]].map(\.frame.minY)
        XCTAssertEqual(order, order.sorted(), "Attached, Top-level sessions and On \(Self.label) are out of order")
        XCTAssertEqual(Set(order).count, order.count, "two of the list's lines share a place: \(order)")
        // the other tests' sessions on the machine can push the workspace's row under the foot of a tablet's list
        // from where a row was: the list's frame reaches under the sidebar, and the row moves up with each drag
        let start = app.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: rows[1].frame.midX, dy: rows[1].frame.midY))
        let end = start.withOffset(CGVector(dx: 0, dy: -Self.revealStep))
        for _ in 0..<Self.reveals {
            let read = ScreenRead.step(lasting: Self.revealWait).poll { ScreenRead.isShown(rows[2]) }
            guard read.answer == .doesNotHold else {
                break
            }
            start.press(
                forDuration: Self.dragPress,
                thenDragTo: end,
                withVelocity: .slow,
                thenHoldForDuration: Self.dragHold
            )
        }
        FakeApp.expect(rows[2], "the row of \(rows[2].identifier)")
        FakeApp.expect(headings[2], "the heading \(headings[2].label) over \(rows[2].identifier)")
        shot("09-top-level-list")
        XCTAssertLessThan(headings[2].frame.minY, rows[2].frame.minY, "\(rows[2].identifier) is not On \(Self.label)")
    }

    // MARK: the chat's active panes

    @MainActor
    internal func testASplitChatPaneWorksWhileTheActivePanesListItThoughTheStatusNamesTheOther() throws {
        let app = try openANewSession("qa-nt-active")
        let status = "ngtermctl session status active --target \"$NGTERM_SESSION_ID\""
        type(
            "ngtermctl session split on --target \"$NGTERM_SESSION_ID\" >/dev/null; (sleep \(Self.activeAfter); "
                + "\(status) --pane primary; sleep 1; \(status) --pane split) >/dev/null 2>&1 & e2e-claude",
            in: app
        )
        let started = Date()
        FakeApp.expect(app.descendants(matching: .any)["chat"].firstMatch, "the agent's chat", lasting: Self.wait)
        let working = FakeApp.element(containing: "Claude Code is working", in: app)
        if Date().timeIntervalSince(started) < TimeInterval(Self.activeAfter - 2) {
            XCTAssertFalse(working.exists, "the chat works before any pane is active")
        }
        shot("10-active-panes-idle")
        FakeApp.expect(working, "Claude Code is working", lasting: Self.wait)
        FakeApp.expect(app.buttons["Stop"], "Stop")
        // the status names the chat's own pane for 1 s first: only after that do the active panes decide
        let splitNamed = started.addingTimeInterval(TimeInterval(Self.activeAfter + 1 + Self.splitSettle))
        let settle = XCTestExpectation(description: "the split pane's status")
        _ = XCTWaiter.wait(for: [settle], timeout: max(splitNamed.timeIntervalSinceNow, 0))
        shot("11-active-panes-working")
        XCTAssertTrue(working.exists, "the chat stopped working once the status named the split pane")
        XCTAssertTrue(app.buttons["Stop"].exists, "Stop went once the status named the split pane")
    }

    // MARK: sign in, the machine, the session

    // a fresh install signed in, the machine added and connected, and a new session `name` open in its terminal
    @MainActor
    private func openANewSession(_ name: String) throws -> XCUIApplication {
        let machine = try E2EMachine.fromEnvironment()
        let app = FakeApp.launchOnTheRealCore(for: self)
        signIn(with: machine, in: app)
        addMachine(machine, in: app)
        app.descendants(matching: .any)["machine-row-\(Self.label)"].firstMatch.tap()
        CatalogDriving.openANewSession(name, in: app)
        // the session runs the user's login shell, whatever it is: the lines below are sh's
        type("exec /bin/sh", in: app)
        // macOS's sh takes the host's long prompt again, which a resize draws over the line above it
        type("PS1='e2e$ '; echo sh-re\"\"ady", in: app)
        expectTerminal("sh-ready", in: app)
        return app
    }

    // the welcome's Import a key, with the machine's key and its passphrase, to its public half, then Done
    @MainActor
    private func signIn(with machine: E2EMachine, in app: XCUIApplication) {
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
        // the system's offer to keep the passphrase in Passwords comes at no fixed time, and takes the next tap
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

    // the machine through the form, its host key trusted, connected
    @MainActor
    private func addMachine(_ machine: E2EMachine, in app: XCUIApplication) {
        FakeApp.showMachines(in: app)
        app.buttons["add-machine"].tap()
        E2EMachine.fill("machine-label", with: Self.label, in: app)
        E2EMachine.fill("machine-host", with: machine.host, in: app)
        E2EMachine.fill("machine-port", with: machine.port, in: app)
        E2EMachine.fill("machine-user", with: machine.user, in: app)
        app.buttons["machine-save"].tap()
        let trust = app.buttons["trust-host-key"]
        FakeApp.expect(trust, "the host key sheet")
        trust.tap()
        let row = NSPredicate(format: "identifier == %@ AND label CONTAINS 'Connected'", "machine-row-\(Self.label)")
        FakeApp.expect(
            app.descendants(matching: .any).matching(row).firstMatch,
            "Connected on the machine's row",
            lasting: Self.wait
        )
    }

    // MARK: the terminal

    // `line` typed at the session's shell, then Return
    @MainActor
    private func type(_ line: String, in app: XCUIApplication) {
        let terminal = app.textViews.firstMatch
        FakeApp.expect(terminal, "the session's terminal")
        terminal.tap()
        app.typeText(line + "\n")
    }

    @MainActor
    private func terminalText(in app: XCUIApplication) -> String {
        (app.textViews.firstMatch.value as? String) ?? ""
    }

    // any terminal view: after a reattach the pane's new view may not be the first one the tree lists
    @MainActor
    private func expectTerminal(_ text: String, in app: XCUIApplication) {
        let showing = app.textViews.matching(NSPredicate(format: "value CONTAINS %@", text)).firstMatch
        FakeApp.expect(showing, "the terminal showing \(text)", lasting: Self.wait)
    }

    @MainActor
    private func expectTerminal(_ what: String, in app: XCUIApplication, shows: @escaping (String) -> Bool) {
        let terminal = app.textViews.firstMatch
        ScreenRead.expect("the terminal never showed \(what)", lasting: Self.wait) {
            ScreenRead.shows(terminal) { shows(($0.value as? String) ?? "") }
        }
    }

    @MainActor
    private func shot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
