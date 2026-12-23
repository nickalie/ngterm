import XCTest

/// A shown pane through a restart on its machine, on a real machine, through the app's real core (mobile/android's
/// `PaneRestartedE2eTest`, `MachineAppRestartedE2eTest` and `ProgramExitedE2eTest`).
///
/// From a fresh install a person imports their key, adds the machine and opens a session, whose own shell then does on
/// the machine what each test needs, in a background job: it restarts the pane twice; it stops the
/// machine's app, ends the attach clients of the private sshd's logins and starts the app again a while later; or it
/// lets a second session stay past its program, as `--wait` does, which a headless machine refuses. The app drives the
/// pane before a restart, so it drives it again after one with no tap on the follower cover.
///
/// The machine is a private `ngterm-headless` behind a private `sshd`, which `scripts/test-ios-e2e.sh` starts. Without
/// a machine the test is skipped.
internal final class RestartsOnAMachineTests: XCTestCase {
    // past the time the app takes to show that the shell's job is armed
    private static let armDelay = 5
    // past the time the app takes to show the first new program, well inside the minute an attach settles in
    private static let between = 25
    // long enough that the app's own reads of the machine, 3, 3, 4, 8 and 16 s apart, are 30 s apart
    private static let away = 38
    // past the time the machine's app takes to serve again
    private static let appStart = 4
    // well inside the time left to the app's own next read when the test taps
    private static let retryNowWait: TimeInterval = 12
    // around the 8 reads, 1 s apart, after which the app takes the end for an exit
    private static let exitAfter: ClosedRange<TimeInterval> = 4...25
    private static let coverWait: TimeInterval = 5
    private static let exited = "The program exited"
    private static let following = "Another device is driving this pane"
    private static let lost = "Connection to \(CatalogDriving.label) lost"

    // a restart ends each process of the pane's session, nohup or not, and macOS has no setsid(1)
    private static let detached = #"perl -MPOSIX -e 'fork and exit; POSIX::setsid(); exec @ARGV'"#

    // sh's functions on the machine: `down` stops its app and `up` starts it on the same state, as the script did, and
    // `drop` ends the attach clients of the sshd's logins
    private static let functions = [
        #"W=$(dirname "$NGTERM_STATE_DIR"); P="$W/headless.pid"; N=ngterm-headless"#,
        #"below() { for c in $(pgrep -P $1); do echo $c; below $c; done; }"#,
        #"down() { kill $(cat $P); n=0; while kill -0 $(cat $P) && [ $n -lt 20 ]; do n=$((n+1)); sleep 1; done; }"#,
        #"drop() { for p in $(below $(cat "$W/sshd/sshd.pid")); do "#
            + #"case "$(ps -o command= -p $p)" in *ngterm-session\ attach*) kill $p;; esac; done; }"#,
        #"up() { env -i NGTERM_STATE_DIR="$W/s" HOME="$W/home" PATH="$W/bin:$W/stage/bin:/usr/bin:/bin" "#
            + #"SHELL=/bin/bash USER="$USER" LOGNAME="$USER" LANG=en_US.UTF-8 nohup "$W/stage/bin/$N" "#
            + #"--skip-agent-setup </dev/null >>"$W/headless.log" 2>&1 & echo $! >$P; }"#,
    ]

    @MainActor
    internal func testAPaneRestartedOnItsMachineShowsTheNewProgramAndNoExit() throws {
        let name = "qa-rs-twice"
        let app = try openANewSession(name)
        let restart = #"ngtermctl session restart --target $NGTERM_SESSION_ID --pane left --command"#
        CatalogDriving.type(
            [
                "export R=\"\(restart)\"",
                #"W=$(dirname "$NGTERM_STATE_DIR")"#,
                "\(Self.detached) sh -xc 'sleep \(Self.armDelay); $R \"echo first-4\"2; echo \"exit $?\"; "
                    + "sleep \(Self.between); $R \"echo second-4\"3; echo \"exit $?\"' "
                    + #"</dev/null >"$W/restarts.log" 2>&1 &"#,
                #"clear; echo restarts-ar""med"#,
            ],
            in: app
        )
        expectTerminal("restarts-armed", in: app)
        var seen: Set<String> = []
        for printed in ["first-42", "second-43"] {
            let showing = terminal(showing: printed, in: app)
            ScreenRead.expect("the pane never showed \(printed)", lasting: CatalogDriving.wait) {
                seen.formUnion(covers(of: name, in: app))
                return ScreenRead.isShown(showing)
            }
            FakeApp.attachScreen("restarted-\(printed)")
        }
        XCTAssertEqual(seen, [], "shown over the restarted pane")

        CatalogDriving.type(["echo typed-$((40 + 4))"], in: app)
        expectTerminal("typed-44", in: app)
        CatalogDriving.backToTheList(in: app)
        FakeApp.expect(CatalogDriving.row(name, in: app), "the restarted session's row")
        FakeApp.attachScreen("restarted-list")
        // a session's row reads as one text, not as a button
        let rows = app.staticTexts.matching(NSPredicate(format: "identifier == %@", "session-\(name)"))
        XCTAssertEqual(rows.count, 1, "the restarted session's rows")
    }

    @MainActor
    internal func testAPaneWaitsForItsMachinesAppAndATapBringsItBack() throws {
        let name = "qa-rs-away"
        let app = try openANewSession(name)
        CatalogDriving.type(
            Self.functions + [
                "(sleep \(Self.armDelay); down; drop; sleep \(Self.away); up) >/dev/null 2>&1 &",
                #"clear; echo relaunch-ar""med"#,
            ],
            in: app
        )
        expectTerminal("relaunch-armed", in: app)
        let armed = Date()
        let panel = app.descendants(matching: .any)["remote-pane-notice"].firstMatch
        var seen: Set<String> = []
        ScreenRead.expect("no reconnecting panel", lasting: CatalogDriving.wait) {
            seen.formUnion(covers(of: name, in: app))
            return ScreenRead.isShown(panel)
        }
        FakeApp.expect(FakeApp.element(containing: Self.lost, in: app), "the panel's title")
        FakeApp.attachScreen("app-away")
        FakeApp.expect(terminal(showing: "relaunch-armed", in: app), "the last screen under the panel")

        // past the app's return: the phone's next own read is far off, so only the tap brings the pane back soon
        let back = armed.addingTimeInterval(TimeInterval(Self.armDelay + Self.away + Self.appStart))
        let returned = XCTestExpectation(description: "the machine's app")
        _ = XCTWaiter.wait(for: [returned], timeout: max(back.timeIntervalSinceNow, 0))
        XCTAssertTrue(panel.exists, "the pane came back on its own before the tap")
        FakeApp.attachScreen("app-away-waiting")
        let tapped = Date()
        panel.tap()
        FakeApp.expectGone(panel, "the panel, after a tap on it", lasting: CatalogDriving.wait)
        FakeApp.expect(terminal(showing: "relaunch-armed", in: app), "the same shell's screen")
        let took = Date().timeIntervalSince(tapped)
        XCTAssertLessThan(took, Self.retryNowWait, "a tap on the panel brought the pane back only after \(took) s")
        FakeApp.attachScreen("app-back")

        CatalogDriving.type(["echo back-$((40 + 2))"], in: app)
        expectTerminal("back-42", in: app)
        seen.formUnion(covers(of: name, in: app))
        XCTAssertEqual(seen.subtracting([Self.lost]), [], "shown while the machine's app restarted")
    }

    @MainActor
    internal func testAProgramThatEndsShowsItsExitAfterAFewSeconds() throws {
        let name = "qa-rs-exit"
        let app = try openANewSession("qa-rs-first")
        CatalogDriving.type(
            Self.functions + [
                "ngtermctl session new --no-select --name \(name) --command "
                    + "'sh -c \"echo program-runs; read key; echo program-ends; exit 3\"'",
                #"(sleep \#(Self.armDelay); down; sed -i '' 's/"initialCommand"/"commandWait":true,&/' "#
                    + #""$W"/s/windows/*.json; up) >/dev/null 2>&1 &"#,
                #"clear; echo program-ma""de"#,
            ],
            in: app
        )
        expectTerminal("program-made", in: app)
        CatalogDriving.backToTheList(in: app)
        let row = CatalogDriving.row(name, in: app)
        CatalogDriving.expectInList(row, "the second session's row", in: app)
        let returned = XCTestExpectation(description: "the machine's app")
        _ = XCTWaiter.wait(for: [returned], timeout: TimeInterval(Self.armDelay + Self.appStart))
        row.tap()
        driveThePane(in: app)
        expectTerminal("program-runs", in: app)
        // the program ends once it reads a line
        CatalogDriving.type([""], in: app)
        expectTerminal("program-ends", in: app)
        let ended = Date()
        let exitCover = FakeApp.element(containing: Self.exited, in: app)
        XCTAssertFalse(exitCover.exists, "the exit showed at once")
        FakeApp.attachScreen("program-ended")
        var seen: Set<String> = []
        ScreenRead.expect("the exit never showed", lasting: CatalogDriving.wait) {
            seen.formUnion(covers(of: name, in: app))
            return ScreenRead.isShown(exitCover)
        }
        let took = Date().timeIntervalSince(ended)
        FakeApp.attachScreen("program-exited")
        XCTAssertTrue(Self.exitAfter.contains(took), "the exit showed after \(took) s")
        XCTAssertEqual(seen.subtracting([Self.exited]), [], "shown before the exit")
    }

    // MARK: the session

    // a fresh install signed in, the machine added, and a new session `name` open in its terminal, in sh
    @MainActor
    private func openANewSession(_ name: String) throws -> XCUIApplication {
        let machine = try E2EMachine.fromEnvironment()
        let app = FakeApp.launchOnTheRealCore(for: self)
        CatalogDriving.signIn(with: machine, in: app)
        CatalogDriving.addMachine(machine, in: app)
        CatalogDriving.openTheMachine(in: app)
        CatalogDriving.openANewSession(name, in: app)
        // macOS's sh takes the host's long prompt again, which a resize draws over the line above it
        CatalogDriving.type(["exec /bin/sh", #"PS1='e2e$ '; echo sh-re""ady"#], in: app)
        expectTerminal("sh-ready", in: app)
        return app
    }

    // takes control of the pane when the machine's own attach leads it
    @MainActor
    private func driveThePane(in app: XCUIApplication) {
        let driving = app.staticTexts[Self.following]
        if driving.waitForExistence(timeout: Self.coverWait) {
            driving.tap()
            FakeApp.expectGone(driving, "the follower cover, after a tap on it")
            FakeApp.expectGone(app.staticTexts["Taking control"], "Taking control")
        }
    }

    // the words over the pane of `name` that say its program, its link or the app's control of it is gone
    @MainActor
    private func covers(of name: String, in app: XCUIApplication) -> Set<String> {
        let ended = ["\(name) is gone", "\(name) on \(CatalogDriving.label) ended"]
        let words = [Self.exited, Self.lost, Self.following] + ended
        return Set(words.filter { FakeApp.element(containing: $0, in: app).exists })
    }

    // any terminal view: after a new attach the pane's view may not be the first one the tree lists
    @MainActor
    private func terminal(showing text: String, in app: XCUIApplication) -> XCUIElement {
        app.textViews.matching(NSPredicate(format: "value CONTAINS %@", text)).firstMatch
    }

    @MainActor
    private func expectTerminal(_ text: String, in app: XCUIApplication) {
        FakeApp.expect(terminal(showing: text, in: app), "the terminal showing \(text)", lasting: CatalogDriving.wait)
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
