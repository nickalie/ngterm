import XCTest

/// A headless machine's sessions list follows the machine's catalog live, on a real machine, through the app's real
/// core.
///
/// The machine starts from a saved window with a file page and a web page (`scripts/test-ios-e2e.sh --seed-pages`).
/// From a fresh install a person imports their key, adds the machine and opens its sessions:
///
/// - each page row says "File page" or "Web page"; a tap opens its page, which Close leaves, and its context menu has
///   Attach, Rename session, whose sheet takes no Rename for the same name or a blank one, and End session;
/// - in a new session a program waits for names on the machine. Rename session on the phone renames a session there,
///   and the machine then makes a session, which the list shows with no refresh;
/// - the next rename stops the machine's ngterm-headless for a minute: the list keeps its rows under "Live updates
///   stopped", with the reason and "Trying again.". The machine goes on, its next catalog stream held a while as a
///   slow link does ("Connecting the live list"), and makes a session meanwhile, which the list shows once it is live
///   again;
/// - the last rename kills the machine's live-session server: each terminal session stays listed, "Ended on" the
///   machine, with no Attach, Duplicate or Chat view, and a tap opens nothing.
///
/// The machine is a private `ngterm-headless` behind a private `sshd`, which `scripts/test-ios-e2e.sh` starts. Without
/// a machine the test is skipped.
internal final class CatalogOnAMachineTests: XCTestCase {
    // how long ngterm-headless stays stopped: past the stream's 35 s of silence
    private static let stopped = 60
    // the silence limit, a margin, and the core's retry
    private static let lostWait: TimeInterval = 120
    private static let session = "qa-cat-shell"
    private static let ended = "Ended on \(CatalogDriving.label)"

    // The program in the session: `c` is ngtermctl on this instance, `shows NAME` waits until the machine's tree has
    // NAME. Each rename on the phone lets the next step go; each wait ends after five minutes.
    private static let program = [
        #"c() { ngtermctl "$@" --socket "$NGTERM_SOCKET"; }"#,
        #"shows() { n=0; until c tree | grep -qF -- "$1"; do n=$((n+1)); [ $n -gt 300 ] && return 1; sleep 1; done; }"#,
        #"W=$(dirname "$NGTERM_STATE_DIR"); H=$(cat "$W/headless.pid"); L=$(cat "$W/live-dir"); B=$(basename "$L")"#,
        "c session new --no-select --name=qa-cat-signal >/dev/null",
        #"(shows qa-cat-go && c session new --no-select --name=qa-cat-made && shows qa-cat-stop && "#
            + #"touch "$W/hold-catalog" && kill -STOP "$H" && sleep \#(stopped); kill -CONT "$H"; "#
            + #"c session new --no-select --name=qa-cat-back && shows qa-cat-end && rm -f "$L/server.sock" && "#
            + #"kill -KILL $(ps -axo pid=,command= | awk -v b="$B" '$3=="server" && $4 ~ b"$" {print $1}')"#
            + #") >/dev/null 2>&1 &"#,
    ]
    // the screen cleared first: the terminal's value, which the test reads, holds only the start of a full screen
    private static let armed = #"clear; [ -n "$H" ] && [ -n "$B" ] && echo "catalog-""armed""#

    // the session name of a row, from its identifier
    @MainActor
    private static func name(of row: XCUIElement) -> String {
        String(row.identifier.dropFirst("session-".count))
    }

    @MainActor
    internal func testTheListFollowsTheMachinesCatalog() throws {
        let machine = try E2EMachine.fromEnvironment()
        let app = FakeApp.launchOnTheRealCore(for: self)
        CatalogDriving.signIn(with: machine, in: app)
        CatalogDriving.addMachine(machine, in: app)
        CatalogDriving.openTheMachine(in: app)

        pageRowsOpenTheirPages(in: app)
        armTheMachine(in: app)
        theListShowsASessionMadeOnTheMachine(in: app)
        theListSaysItIsLostAndComesBack(in: app)
        endedRowsStayAndOpenNothing(in: app)
    }

    @MainActor
    private func pageRowsOpenTheirPages(in app: XCUIApplication) {
        let file = CatalogDriving.row(saying: "File page", in: app)
        let web = CatalogDriving.row(saying: "Web page", in: app)
        CatalogDriving.expectInList(file, "the file page's row", in: app)
        CatalogDriving.expectInList(web, "the web page's row", in: app)
        XCTAssertEqual(
            ScreenRead.now { ScreenRead.isGone(CatalogDriving.anyBanner(in: app)) },
            .holds,
            "a banner shows while the list follows the machine"
        )
        FakeApp.attachScreen("page-rows")
        CatalogDriving.expectATapOpensThePage(file, of: Self.name(of: file), in: app)

        let name = Self.name(of: web)
        CatalogDriving.expectAPageMenu(of: web, "the web page's row", in: app)
        FakeApp.attachScreen("page-row-menu")
        let field = CatalogDriving.openRenameAndClear(name, in: app)
        FakeApp.attachScreen("rename-sheet-blank")
        app.buttons["Cancel"].tap()
        FakeApp.expectGone(field, "the Rename session sheet", lasting: CatalogDriving.wait)
    }

    @MainActor
    private func armTheMachine(in app: XCUIApplication) {
        CatalogDriving.openANewSession(Self.session, in: app)
        CatalogDriving.type(Self.program, in: app)
        FakeApp.attachScreen("program-typed")
        CatalogDriving.type([Self.armed], in: app)
        CatalogDriving.expectTerminal("the program armed", in: app) { $0.contains("catalog-armed") }
        FakeApp.attachScreen("program-armed")
        CatalogDriving.backToTheList(in: app)
    }

    @MainActor
    private func theListShowsASessionMadeOnTheMachine(in app: XCUIApplication) {
        CatalogDriving.rename("qa-cat-signal", to: "qa-cat-go", in: app)
        // the machine makes it only once its tree has the phone's rename
        CatalogDriving.expectInList(CatalogDriving.row("qa-cat-made", in: app), "the machine's new session", in: app)
        FakeApp.attachScreen("made-on-the-machine")
    }

    @MainActor
    private func theListSaysItIsLostAndComesBack(in app: XCUIApplication) {
        CatalogDriving.rename("qa-cat-made", to: "qa-cat-stop", in: app)
        let lost = CatalogDriving.banner(saying: "Live updates stopped", in: app)
        FakeApp.expect(lost, "the disconnected banner", lasting: Self.lostWait)
        let said = lost.label
        XCTAssertTrue(said.contains("Trying again."), "the disconnected banner does not say it tries again: \(said)")
        FakeApp.attachScreen("catalog-disconnected")
        CatalogDriving.expectInList(
            CatalogDriving.row("qa-cat-stop", in: app),
            "the rows while the list is disconnected",
            in: app
        )

        let connecting = CatalogDriving.banner(saying: "Connecting the live list", in: app)
        FakeApp.expect(connecting, "the connecting banner", lasting: Self.lostWait)
        FakeApp.attachScreen("catalog-connecting")

        CatalogDriving.expectInList(
            CatalogDriving.row("qa-cat-back", in: app),
            "the session made while the list was not live",
            in: app
        )
        FakeApp.expectGone(CatalogDriving.anyBanner(in: app), "the banner", lasting: CatalogDriving.wait)
        FakeApp.attachScreen("catalog-back")
    }

    @MainActor
    private func endedRowsStayAndOpenNothing(in app: XCUIApplication) {
        CatalogDriving.rename("qa-cat-back", to: "qa-cat-end", in: app)
        let endedRow = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'session-qa-cat-end' AND label CONTAINS %@", Self.ended))
            .firstMatch
        CatalogDriving.expectInList(endedRow, "qa-cat-end as ended", in: app)
        FakeApp.attachScreen("ended-rows")
        CatalogDriving.expectAnInertMenu(of: endedRow, "the ended row", in: app)
        FakeApp.attachScreen("ended-row-menu")
        // the menu goes with Rename session's sheet, cancelled
        let field = CatalogDriving.openRenameAndClear("qa-cat-end", in: app)
        app.buttons["Cancel"].tap()
        FakeApp.expectGone(field, "the Rename session sheet", lasting: CatalogDriving.wait)
        CatalogDriving.expectATapOpensNothing(endedRow, of: "qa-cat-end", in: app)
    }

    deinit {
        // nothing to release: XCTest owns the app it launched
    }
}
