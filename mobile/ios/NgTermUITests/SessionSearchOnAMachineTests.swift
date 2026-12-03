import XCTest

/// Searching and collapsing the session lists on a real machine, through the app's real core.
///
/// From a fresh install a person imports their key, adds the machine and opens a named session. In its shell they
/// make companions of it (one in another folder, one with a context, one waiting) and other sessions, with ngtermctl.
/// On the machine's sessions the search finds a session by its name, folder, context and status, keeps a matching
/// companion's parent over it and says when nothing matches; the chevron collapses the companions, and the choice
/// stays after the app starts again. In the machines' column (a phone's Sessions page) the attached sessions take the
/// same search and the same collapse, and a collapse made there shows on the machine's sessions too.
///
/// The machine is a private `ngterm-headless` behind a private `sshd`, which `scripts/test-ios-e2e.sh` starts. Without
/// a machine the test is skipped.
internal final class SessionSearchOnAMachineTests: XCTestCase {
    private static let seeded = "SEEDED-42"
    private static let nothing = "zzz-none"

    @MainActor
    internal func testTheMachinesSessionsSearchAndCollapseTheirCompanions() throws {
        let machine = try E2EMachine.fromEnvironment()
        addTeardownBlock { @MainActor in
            XCUIDevice.shared.appearance = .light
        }
        var app = FakeApp.launchOnTheRealCore(for: self)
        let parent = "qa-api"
        let companions = ["qa-db", "qa-web", "qa-jobs", "qa-cache"]
        let others = ["qa-notes", "qa-misc"]
        seed(machine, parent: parent, companions: companions, others: others, folder: "qa-ledger", in: app)
        // the context and the status come with the machine's listing, which a pull on the list reads again
        refreshTheList(in: app)
        for name in [parent] + companions + others {
            CatalogDriving.expectInList(CatalogDriving.row(name, in: app), name, in: app)
        }
        shot("01-machine-list")

        // a search finds a session by its folder, its context, its status and its name, case aside
        let finds = [
            ("ledger", "qa-db"), ("checkout", "qa-web"), ("blocked", "qa-jobs"), ("QA-MISC", "qa-misc"),
            ("qa-db ledger", "qa-db"),
        ]
        for (query, match) in finds {
            search(query, column: false, in: app)
            FakeApp.expect(CatalogDriving.row(match, in: app), "\(match), which \(query) finds")
            FakeApp.expectGone(CatalogDriving.row("qa-notes", in: app), "qa-notes, which \(query) doesn't find")
            if companions.contains(match) {
                FakeApp.expect(CatalogDriving.row(parent, in: app), "the parent of \(match)")
            }
            shot("02-search-\(query)")
        }
        // the word the row shows for blocked: recorded, not asserted (QA probe)
        search("waiting", column: false, in: app)
        let shown = CatalogDriving.row("qa-jobs", in: app).waitForExistence(timeout: 3)
        shot("02-probe-waiting-finds-qa-jobs-\(shown)")
        search(Self.nothing, column: false, in: app)
        FakeApp.expect(app.descendants(matching: .any)["sessions-no-match"].firstMatch, "the no-results view")
        shot("03-no-match")
        endSearch(column: false, in: app)
        FakeApp.expect(CatalogDriving.row("qa-notes", in: app), "every session again")

        // the chevron collapses the companions and says how many it hides
        let toggle = companionsToggle(of: parent, column: false, in: app)
        XCTAssertEqual(toggle.label, "Hide the companions of \(parent)")
        toggle.tap()
        for name in companions {
            FakeApp.expectGone(CatalogDriving.row(name, in: app), "\(name), collapsed")
        }
        FakeApp.expect(FakeApp.element(containing: "4 companions", in: app), "the hidden companions' count")
        XCTAssertEqual(companionsToggle(of: parent, column: false, in: app).label, "Show the 4 companions of \(parent)")
        shot("04-collapsed")

        // a match inside the collapsed family shows while the search holds
        search("ledger", column: false, in: app)
        FakeApp.expect(CatalogDriving.row("qa-db", in: app), "the match inside the collapsed family")
        shot("05-collapsed-search")
        endSearch(column: false, in: app)
        FakeApp.expectGone(CatalogDriving.row("qa-db", in: app), "qa-db, collapsed again")

        XCUIDevice.shared.appearance = .dark
        shot("06-collapsed-dark")
        search(Self.nothing, column: false, in: app)
        FakeApp.expect(app.descendants(matching: .any)["sessions-no-match"].firstMatch, "the no-results view")
        shot("07-no-match-dark")
        endSearch(column: false, in: app)
        XCUIDevice.shared.appearance = .light

        // the collapse stays after the app starts again
        app.terminate()
        app = FakeApp.launchOnTheRealCore(for: self)
        FakeApp.showMachines(in: app)
        CatalogDriving.openTheMachine(in: app)
        CatalogDriving.expectInList(CatalogDriving.row(parent, in: app), parent, in: app)
        FakeApp.expectGone(CatalogDriving.row("qa-db", in: app), "qa-db, still collapsed after a restart")
        XCTAssertEqual(companionsToggle(of: parent, column: false, in: app).label, "Show the 4 companions of \(parent)")
        shot("08-collapsed-after-restart")
        companionsToggle(of: parent, column: false, in: app).tap()
        for name in companions {
            CatalogDriving.expectInList(CatalogDriving.row(name, in: app), "\(name), expanded", in: app)
        }
        shot("09-expanded")
    }

    @MainActor
    internal func testTheMachinesColumnSearchesAndCollapsesTheAttachedSessionsAsTheMachineListDoes() throws {
        let machine = try E2EMachine.fromEnvironment()
        addTeardownBlock { @MainActor in
            XCUIDevice.shared.appearance = .light
        }
        var app = FakeApp.launchOnTheRealCore(for: self)
        let parent = "qa-col-api"
        seed(
            machine,
            parent: parent,
            companions: ["qa-col-db", "qa-col-web"],
            others: ["qa-col-notes"],
            folder: "qa-col-ledger",
            in: app
        )
        for name in ["qa-col-db", "qa-col-notes"] {
            attach(name, in: app)
        }
        showColumn(in: app)
        for name in [parent, "qa-col-db", "qa-col-notes"] {
            FakeApp.expect(sidebarRow(name, in: app), "\(name) attached in the column")
        }
        shot("11-column")

        // a collapse in the column shows on the machine's sessions too
        let toggle = companionsToggle(of: parent, column: true, in: app)
        XCTAssertEqual(toggle.label, "Hide the companions of \(parent)")
        toggle.tap()
        FakeApp.expectGone(sidebarRow("qa-col-db", in: app), "the collapsed companion in the column")
        FakeApp.expect(sidebarRow("qa-col-notes", in: app), "another family")
        XCTAssertEqual(companionsToggle(of: parent, column: true, in: app).label, "Show the 1 companion of \(parent)")
        shot("12-column-collapsed")
        openTheMachineFromTheColumn(in: app)
        CatalogDriving.expectInList(CatalogDriving.row(parent, in: app), parent, in: app)
        reveal(CatalogDriving.row(parent, in: app), in: app)
        FakeApp.expectGone(CatalogDriving.row("qa-col-db", in: app), "qa-col-db on the machine's sessions")
        XCTAssertEqual(companionsToggle(of: parent, column: false, in: app).label, "Show the 2 companions of \(parent)")
        shot("13-machine-list-collapsed-from-column")
        companionsToggle(of: parent, column: false, in: app).tap()
        CatalogDriving.expectInList(CatalogDriving.row("qa-col-db", in: app), "qa-col-db, expanded", in: app)
        showColumn(in: app)
        FakeApp.expect(sidebarRow("qa-col-db", in: app), "the companion, expanded from the machine's sessions")

        // the column's search
        search("ledger", column: true, in: app)
        FakeApp.expect(sidebarRow("qa-col-db", in: app), "the folder's match")
        FakeApp.expectGone(sidebarRow("qa-col-notes", in: app), "qa-col-notes, which the search doesn't find")
        shot("14-column-search")
        search(Self.nothing, column: true, in: app)
        FakeApp.expect(app.descendants(matching: .any)["machines-no-match"].firstMatch, "the no-results view")
        shot("15-column-no-match")
        XCUIDevice.shared.appearance = .dark
        shot("16-column-no-match-dark")
        endSearch(column: true, in: app)
        FakeApp.expect(sidebarRow("qa-col-notes", in: app), "every attached session again")
        shot("17-column-dark")
        XCUIDevice.shared.appearance = .light

        // collapsed in the column, still collapsed on the machine's sessions after the app starts again: a restart
        // attaches nothing until a session is opened, so the column lists none then
        companionsToggle(of: parent, column: true, in: app).tap()
        FakeApp.expectGone(sidebarRow("qa-col-db", in: app), "the collapsed companion in the column")
        app.terminate()
        app = FakeApp.launchOnTheRealCore(for: self)
        FakeApp.showMachines(in: app)
        CatalogDriving.openTheMachine(in: app)
        CatalogDriving.expectInList(CatalogDriving.row(parent, in: app), parent, in: app)
        FakeApp.expectGone(CatalogDriving.row("qa-col-db", in: app), "qa-col-db, still collapsed after a restart")
        XCTAssertEqual(companionsToggle(of: parent, column: false, in: app).label, "Show the 2 companions of \(parent)")
        shot("18-collapsed-from-column-after-restart")
    }

    // MARK: the machine

    // sign in, the machine, the session `parent` and, from its shell, its companions (the first in `folder`, the
    // second with a context, the third waiting) and the other sessions; ends on the machine's sessions
    @MainActor
    private func seed(
        _ machine: E2EMachine,
        parent: String,
        companions: [String],
        others: [String],
        folder: String,
        in app: XCUIApplication
    ) {
        CatalogDriving.signIn(with: machine, in: app)
        CatalogDriving.addMachine(machine, in: app)
        CatalogDriving.openTheMachine(in: app)
        CatalogDriving.openANewSession(parent, in: app)
        // zsh does not split a variable into words, so each call names the socket itself; errors go to a file
        var lines = [
            "P=$NGTERM_SESSION_ID; E=~/qa-seed.err; rm -f $E; mkdir -p ~/\(folder)",
            "n() { ngtermctl \"$@\" --socket \"$NGTERM_SOCKET\" 2>>$E; }",
            "c() { n session new --parent \"$P\" --name \"$1\" --cwd \"${2:-$HOME}\"; }",
        ]
        for (index, name) in companions.enumerated() {
            lines.append("C\(index)=$(c \(name) \(index == 0 ? "~/\(folder)" : ""))")
        }
        lines.append("n session context 'checkout flow' --target \"$C1\"")
        if companions.count > 2 {
            lines.append("n session status blocked --target \"$C2\"")
        }
        lines += others.map { "n session new --name \($0) >/dev/null" }
        // a long screen does not fit the terminal's accessibility value: the marker goes on a cleared one
        lines.append("clear; cat $E; echo SEEDED-$((40+2))")
        CatalogDriving.type(lines, in: app)
        CatalogDriving.expectTerminal(Self.seeded, in: app) { $0.contains(Self.seeded) }
        shot("00-seeded-\(parent)")
        CatalogDriving.backToTheList(in: app)
        hideTheKeyboard(in: app)
    }

    // the session `name` opened from the machine's sessions, which attaches it, and the list again
    @MainActor
    private func attach(_ name: String, in app: XCUIApplication) {
        let row = CatalogDriving.row(name, in: app)
        CatalogDriving.expectInList(row, name, in: app)
        reveal(row, in: app)
        row.tap()
        let take = app.buttons["Take control"]
        if take.waitForExistence(timeout: 3) {
            take.tap()
        }
        let title = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'session-title' AND label CONTAINS %@", name))
            .firstMatch
        FakeApp.expect(title, "the session view of \(name)")
        CatalogDriving.backToTheList(in: app)
        hideTheKeyboard(in: app)
    }

    // MARK: the lists

    // the machine's sessions pulled down from a row until the listing gives qa-jobs its status: a pull from the
    // window's top edge would move an iPad's window instead
    @MainActor
    private func refreshTheList(in app: XCUIApplication) {
        let row = CatalogDriving.row("qa-api", in: app)
        FakeApp.expect(row, "qa-api on the machine's sessions")
        let waiting = FakeApp.element(containing: "Waiting", in: app)
        for _ in 0..<3 where !waiting.waitForExistence(timeout: 3) {
            let start = row.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            start.press(forDuration: 0.1, thenDragTo: start.withOffset(CGVector(dx: 0, dy: 400)))
        }
        FakeApp.expect(waiting, "the status of qa-jobs after a refresh")
    }

    // an iPad's soft keyboard, which the terminal keeps up beside the lists, put away with its own key
    @MainActor
    private func hideTheKeyboard(in app: XCUIApplication) {
        guard UIDevice.current.userInterfaceIdiom == .pad else {
            return
        }
        let hide = NSPredicate(format: "label ==[c] 'Hide keyboard' OR label ==[c] 'Dismiss keyboard'")
        let key = app.keyboards.descendants(matching: .any).matching(hide).firstMatch
        if key.waitForExistence(timeout: 3) {
            key.tap()
        }
        FakeApp.expectGone(app.keyboards.firstMatch, "the soft keyboard")
    }

    // `row` moved up from under a phone's search bar, which floats over the list's foot
    @MainActor
    private func reveal(_ row: XCUIElement, in app: XCUIApplication) {
        let bar = app.searchFields.firstMatch
        let foot = app.windows.firstMatch.frame.midY
        guard bar.exists, bar.frame.minY > foot, row.frame.maxY > bar.frame.minY else {
            return
        }
        let start = row.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.1))
        start.press(forDuration: 0.1, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -300)))
    }

    // the machines' column with the attached sessions: a phone goes back to it; an iPad shows it beside
    @MainActor
    private func showColumn(in app: XCUIApplication) {
        let add = app.buttons["add-machine"]
        for _ in 0..<3 where ScreenRead.now({ ScreenRead.isShown(add) }) != .holds {
            app.navigationBars.buttons.element(boundBy: 0).tap()
        }
        FakeApp.expect(add, "the machines")
    }

    @MainActor
    private func openTheMachineFromTheColumn(in app: XCUIApplication) {
        showColumn(in: app)
        CatalogDriving.openTheMachine(in: app)
    }

    // an attached session's row in the column, by its name: the row's identifier holds the session's id
    @MainActor
    private func sidebarRow(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH 'sidebar-session-' AND label BEGINSWITH %@", name))
            .firstMatch
    }

    // the control over the companions of `name` in the column or on the machine's sessions: an iPad shows both
    // lists, the column at the leading side
    @MainActor
    private func companionsToggle(of name: String, column: Bool, in app: XCUIApplication) -> XCUIElement {
        leading(app.buttons.matching(identifier: "companions-\(name)"), first: column, "the companions of \(name)")
    }

    @MainActor
    private func searchField(column: Bool, in app: XCUIApplication) -> XCUIElement {
        let fields = app.searchFields
        if !fields.firstMatch.waitForExistence(timeout: 2) {
            app.buttons["Search"].firstMatch.tap()
        }
        return leading(fields, first: column, "the search field")
    }

    @MainActor
    private func leading(_ query: XCUIElementQuery, first: Bool, _ what: String) -> XCUIElement {
        FakeApp.expect(query.firstMatch, what)
        let all = query.allElementsBoundByIndex.filter(\.exists)
        let sorted = all.sorted { $0.frame.minX < $1.frame.minX }
        guard let pick = first ? sorted.first : sorted.last else {
            return query.firstMatch
        }
        return pick
    }

    // the search field of the list holds `text`, typed after what it held is cleared
    @MainActor
    private func search(_ text: String, column: Bool, in app: XCUIApplication) {
        let field = searchField(column: column, in: app)
        field.tap()
        let clear = field.buttons["Clear text"]
        if clear.exists {
            clear.tap()
            // an iPad's field gives up the keyboard when it is cleared
            field.tap()
        }
        field.typeText(text)
    }

    // the search cleared and closed
    @MainActor
    private func endSearch(column: Bool, in app: XCUIApplication) {
        let field = searchField(column: column, in: app)
        let clear = field.buttons["Clear text"]
        if clear.exists {
            clear.tap()
        }
        let cancel = app.buttons["Cancel"]
        if cancel.exists {
            cancel.tap()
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
