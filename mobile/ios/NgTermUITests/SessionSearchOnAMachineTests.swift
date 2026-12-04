import XCTest

/// Searching and collapsing the session lists on a real machine, through the app's real core.
///
/// From a fresh install a person imports their key, adds the machine and opens a named session. In its shell they
/// make companions of it (one in another folder and working, one with a context, one waiting, one done) and other
/// sessions, with ngtermctl. On the machine's sessions the search finds a session by its name, folder, context and the
/// status word its row shows (the origin's names for the statuses find none), keeps a matching companion's parent over
/// it and says when nothing matches; the chevron collapses the companions, and the choice stays after the app starts
/// again. In the machines' column (a phone's Sessions page) the attached sessions take the same search and the same
/// collapse, and a collapse made there shows on the machine's sessions too.
///
/// The machine is a private `ngterm-headless` behind a private `sshd`, which `scripts/test-ios-e2e.sh` starts. Without
/// a machine the test is skipped.
internal final class SessionSearchOnAMachineTests: XCTestCase {
    private struct HomeHoldsASearchedWord: Error, CustomStringConvertible {
        let home: String
        let word: String

        var description: String {
            "the machine's home \(home) holds the searched word \(word): set MOBILE_E2E_WORK_ROOT to a path without it"
        }
    }

    private static let seeded = "SEEDED-42"
    private static let nothing = "zzz-none"
    // the core searches a session's whole folder, which is under the machine's home
    private static let searched = [
        "ledger", "checkout", "waiting", "working", "done", "active", "blocked", "completed", "qa-misc", nothing,
    ]

    // every session would match a word that the home holds, and the checks that a search finds none would fail
    private static func expectAHomeFreeOfTheSearchedWords(_ machine: E2EMachine) throws {
        let home = machine.home.lowercased()
        if let word = searched.first(where: { home.contains($0) }) {
            throw HomeHoldsASearchedWord(home: machine.home, word: word)
        }
    }

    @MainActor
    internal func testTheMachinesSessionsSearchAndCollapseTheirCompanions() throws {
        let machine = try E2EMachine.fromEnvironment()
        addTeardownBlock { @MainActor in
            XCUIDevice.shared.appearance = .light
        }
        var app = FakeApp.launchOnTheRealCore(for: self)
        let parent = "qa-api"
        let family = [("qa-db", "active"), ("qa-web", ""), ("qa-jobs", "blocked"), ("qa-cache", "completed")]
        let companions = family.map(\.0)
        let others = ["qa-notes", "qa-misc"]
        try seed(machine, parent: parent, companions: family, others: others, folder: "qa-ledger", in: app)
        // the context and the status come with the machine's listing, which a pull on the list reads again
        SessionLists.refreshTheList(in: app)
        for name in [parent] + companions + others {
            CatalogDriving.expectInList(CatalogDriving.row(name, in: app), name, in: app)
        }
        shot("01-machine-list")

        // a search finds a session by its folder, its context, its status word and its name, case aside
        let finds = [
            ("ledger", "qa-db"), ("checkout", "qa-web"), ("waiting", "qa-jobs"), ("QA-MISC", "qa-misc"),
            ("qa-db ledger", "qa-db"),
        ]
        for (query, match) in finds {
            SessionLists.search(query, column: false, in: app)
            FakeApp.expect(CatalogDriving.row(match, in: app), "\(match), which \(query) finds")
            FakeApp.expectGone(CatalogDriving.row("qa-notes", in: app), "qa-notes, which \(query) doesn't find")
            if companions.contains(match) {
                FakeApp.expect(CatalogDriving.row(parent, in: app), "the parent of \(match)")
            }
            shot("02-search-\(query)")
        }
        searchesByStatusWord(in: app)
        SessionLists.search(Self.nothing, column: false, in: app)
        FakeApp.expect(app.descendants(matching: .any)["sessions-no-match"].firstMatch, "the no-results view")
        shot("03-no-match")
        SessionLists.endSearch(column: false, in: app)
        FakeApp.expect(CatalogDriving.row("qa-notes", in: app), "every session again")

        // the chevron collapses the companions and says how many it hides
        SessionLists.expectToggle("Hide the companions of \(parent)", of: parent, column: false, in: app)
        SessionLists.companionsToggle(of: parent, column: false, in: app).tap()
        for name in companions {
            FakeApp.expectGone(CatalogDriving.row(name, in: app), "\(name), collapsed")
        }
        FakeApp.expect(FakeApp.element(containing: "4 companions", in: app), "the hidden companions' count")
        SessionLists.expectToggle("Show the 4 companions of \(parent)", of: parent, column: false, in: app)
        shot("04-collapsed")

        // a match inside the collapsed family shows while the search holds
        SessionLists.search("ledger", column: false, in: app)
        FakeApp.expect(CatalogDriving.row("qa-db", in: app), "the match inside the collapsed family")
        shot("05-collapsed-search")
        SessionLists.endSearch(column: false, in: app)
        FakeApp.expectGone(CatalogDriving.row("qa-db", in: app), "qa-db, collapsed again")

        XCUIDevice.shared.appearance = .dark
        shot("06-collapsed-dark")
        SessionLists.search(Self.nothing, column: false, in: app)
        FakeApp.expect(app.descendants(matching: .any)["sessions-no-match"].firstMatch, "the no-results view")
        shot("07-no-match-dark")
        SessionLists.endSearch(column: false, in: app)
        XCUIDevice.shared.appearance = .light

        // the collapse stays after the app starts again
        app.terminate()
        app = FakeApp.launchOnTheRealCore(for: self)
        FakeApp.showMachines(in: app)
        CatalogDriving.openTheMachine(in: app)
        CatalogDriving.expectInList(CatalogDriving.row(parent, in: app), parent, in: app)
        FakeApp.expectGone(CatalogDriving.row("qa-db", in: app), "qa-db, still collapsed after a restart")
        SessionLists.expectToggle("Show the 4 companions of \(parent)", of: parent, column: false, in: app)
        shot("08-collapsed-after-restart")
        SessionLists.companionsToggle(of: parent, column: false, in: app).tap()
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
        try seed(
            machine,
            parent: parent,
            companions: [("qa-col-db", "completed"), ("qa-col-web", "")],
            others: ["qa-col-notes"],
            folder: "qa-col-ledger",
            in: app
        )
        for name in ["qa-col-db", "qa-col-notes"] {
            SessionLists.attach(name, in: app)
        }
        SessionLists.showColumn(in: app)
        for name in [parent, "qa-col-db", "qa-col-notes"] {
            FakeApp.expect(SessionLists.sidebarRow(name, in: app), "\(name) attached in the column")
        }
        shot("11-column")

        // a collapse in the column shows on the machine's sessions too
        SessionLists.expectToggle("Hide the companions of \(parent)", of: parent, column: true, in: app)
        SessionLists.companionsToggle(of: parent, column: true, in: app).tap()
        FakeApp.expectGone(SessionLists.sidebarRow("qa-col-db", in: app), "the collapsed companion in the column")
        FakeApp.expect(SessionLists.sidebarRow("qa-col-notes", in: app), "another family")
        SessionLists.expectToggle("Show the 1 companion of \(parent)", of: parent, column: true, in: app)
        shot("12-column-collapsed")
        SessionLists.openTheMachineFromTheColumn(in: app)
        CatalogDriving.expectInList(CatalogDriving.row(parent, in: app), parent, in: app)
        SessionLists.reveal(CatalogDriving.row(parent, in: app), in: app)
        FakeApp.expectGone(CatalogDriving.row("qa-col-db", in: app), "qa-col-db on the machine's sessions")
        SessionLists.expectToggle("Show the 2 companions of \(parent)", of: parent, column: false, in: app)
        shot("13-machine-list-collapsed-from-column")
        SessionLists.companionsToggle(of: parent, column: false, in: app).tap()
        CatalogDriving.expectInList(CatalogDriving.row("qa-col-db", in: app), "qa-col-db, expanded", in: app)
        SessionLists.showColumn(in: app)
        FakeApp.expect(SessionLists.sidebarRow("qa-col-db", in: app), "qa-col-db, expanded on the machine's sessions")

        // the column's search
        SessionLists.search("ledger", column: true, in: app)
        FakeApp.expect(SessionLists.sidebarRow("qa-col-db", in: app), "the folder's match")
        FakeApp.expectGone(SessionLists.sidebarRow("qa-col-notes", in: app), "qa-col-notes, which ledger doesn't find")
        shot("14-column-search")
        // the status word the attached row shows
        SessionLists.search("done", column: true, in: app)
        FakeApp.expect(SessionLists.sidebarRow("qa-col-db", in: app), "qa-col-db, which done finds")
        FakeApp.expectGone(SessionLists.sidebarRow("qa-col-notes", in: app), "qa-col-notes, which done doesn't find")
        shot("14-column-search-status")
        SessionLists.search(Self.nothing, column: true, in: app)
        FakeApp.expect(app.descendants(matching: .any)["machines-no-match"].firstMatch, "the no-results view")
        shot("15-column-no-match")
        XCUIDevice.shared.appearance = .dark
        shot("16-column-no-match-dark")
        SessionLists.endSearch(column: true, in: app)
        FakeApp.expect(SessionLists.sidebarRow("qa-col-notes", in: app), "every attached session again")
        shot("17-column-dark")
        XCUIDevice.shared.appearance = .light

        // collapsed in the column, still collapsed on the machine's sessions after the app starts again: a restart
        // attaches nothing until a session is opened, so the column lists none then
        SessionLists.companionsToggle(of: parent, column: true, in: app).tap()
        FakeApp.expectGone(SessionLists.sidebarRow("qa-col-db", in: app), "the collapsed companion in the column")
        app.terminate()
        app = FakeApp.launchOnTheRealCore(for: self)
        FakeApp.showMachines(in: app)
        CatalogDriving.openTheMachine(in: app)
        CatalogDriving.expectInList(CatalogDriving.row(parent, in: app), parent, in: app)
        FakeApp.expectGone(CatalogDriving.row("qa-col-db", in: app), "qa-col-db, still collapsed after a restart")
        SessionLists.expectToggle("Show the 2 companions of \(parent)", of: parent, column: false, in: app)
        shot("18-collapsed-from-column-after-restart")
    }

    // MARK: the machine

    // sign in, the machine, the session `parent` and, from its shell, its companions (the first in `folder`, the
    // second with a context, each with its status: the status's wire name, or none for "") and the other sessions;
    // ends on the machine's sessions
    @MainActor
    private func seed(
        _ machine: E2EMachine,
        parent: String,
        companions: [(name: String, status: String)],
        others: [String],
        folder: String,
        in app: XCUIApplication
    ) throws {
        try Self.expectAHomeFreeOfTheSearchedWords(machine)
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
        for (index, companion) in companions.enumerated() {
            lines.append("C\(index)=$(c \(companion.name) \(index == 0 ? "~/\(folder)" : ""))")
        }
        lines.append("n session context 'checkout flow' --target \"$C1\"")
        for (index, status) in companions.map(\.status).enumerated() where !status.isEmpty {
            lines.append("n session status \(status) --target \"$C\(index)\"")
        }
        lines += others.map { "n session new --name \($0) >/dev/null" }
        // a long screen does not fit the terminal's accessibility value: the marker goes on a cleared one
        lines.append("clear; cat $E; echo SEEDED-$((40+2))")
        CatalogDriving.type(lines, in: app)
        CatalogDriving.expectTerminal(Self.seeded, in: app) { $0.contains(Self.seeded) }
        shot("00-seeded-\(parent)")
        CatalogDriving.backToTheList(in: app)
        SessionLists.hideTheKeyboard(in: app)
    }

    // each status word a row shows finds its session alone; the origin's name for it finds none
    @MainActor
    private func searchesByStatusWord(in app: XCUIApplication) {
        let statuses = [("Working", "qa-db"), ("WAITING", "qa-jobs"), ("done", "qa-cache")]
        for (word, match) in statuses {
            SessionLists.search(word, column: false, in: app)
            FakeApp.expect(CatalogDriving.row(match, in: app), "\(match), which \(word) finds")
            for (_, other) in statuses where other != match {
                FakeApp.expectGone(CatalogDriving.row(other, in: app), "\(other), which \(word) doesn't find")
            }
            shot("02-status-\(word)")
        }
        for wireName in ["active", "blocked", "completed"] {
            SessionLists.search(wireName, column: false, in: app)
            let noMatch = app.descendants(matching: .any)["sessions-no-match"].firstMatch
            FakeApp.expect(noMatch, "no session for \(wireName)")
            shot("02-status-wire-\(wireName)")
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
