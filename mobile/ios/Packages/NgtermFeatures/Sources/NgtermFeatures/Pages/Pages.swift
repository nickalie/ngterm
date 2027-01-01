import NgtermCore
import NgtermDesign
import Observation

/// The pages that the machines opened, and the page sessions that the user holds open.
///
/// A machine opens a page over an attached session or one of its panes, and the core hands it over, changes it and
/// takes it back; each page has a web view of its own (``PageBrowsing``) from the moment it opens until it closes,
/// wherever it shows and while it is hidden. A page session is one that the user opened from a list (``open(_:)``): it
/// stays open as an attached session does, until the user leaves it, it ends on its machine, or its machine is
/// disconnected.
@preconcurrency
@MainActor
@Observable
public final class Pages {
    /// Makes what draws a page with its setup alone, reporting to the core.
    ///
    /// It hands the first closure each address that the user may open in the browser, and runs the second one when the
    /// page wants to close.
    public typealias BrowserMaker =
        @MainActor (
            RemotePage, PageSetup, any PageCoreClient, @escaping @MainActor (String) -> Void,
            @escaping @MainActor () -> Void
        ) -> any PageBrowsing

    /// The pages open, oldest first.
    public private(set) var pages: [OpenPage] = []
    /// The page sessions the user opened and did not leave, with how each stands.
    public private(set) var sessions: [SessionKey: PageSessionLife] = [:] {
        didSet {
            if sessions != oldValue {
                for watcher in watchers {
                    watcher()
                }
            }
        }
    }

    @ObservationIgnored private let connections: Connections
    @ObservationIgnored private let browsers: BrowserMaker
    @ObservationIgnored private var watchers: [@MainActor () -> Void] = []
    @ObservationIgnored private var theme: PageTheme?

    /// Whether the core holds a page session open.
    public var isHolding: Bool {
        sessions.values.contains(where: \.isHeld)
    }

    /// The pages over `connections`, whose events they take from now on, each drawn by what `browsers` makes (its web
    /// view unless a test gives its own).
    @preconcurrency
    public init(connections: Connections, browsers: BrowserMaker? = nil) {
        self.connections = connections
        self.browsers =
            browsers ?? { page, setup, core, offer, close in
                PageBrowser(page: page, setup: setup, core: core, offer: offer, close: close)
            }
        connections.listen { [weak self] event in
            self?.receive(event)
        }
        connections.watchDisconnects { [weak self] machineId in
            self?.disconnected(machineId)
        }
    }

    /// Tells the core that the app shows pages, so the machines hand theirs over.
    internal func showPages() {
        // a core that has stopped shows none
        try? connections.core.showPages(true)
    }

    /// Calls `watcher` after each change of ``sessions`` from now on.
    internal func watchSessions(_ watcher: @escaping @MainActor () -> Void) {
        watchers.append(watcher)
    }

    /// Draws the pages in the colors of `palette`, those open now included.
    public func wear(_ palette: TerminalPalette) {
        let next = PageTheme(palette)
        guard next != theme else {
            return
        }
        theme = next
        // a core that has stopped draws nothing
        try? connections.core.setPageTheme(next)
    }

    /// The page that covers the whole of `session`, if one shows.
    public func page(over session: SessionKey) -> OpenPage? {
        pages.last { $0.session == session && $0.page.paneId == nil && !$0.page.isSession && !$0.page.hidden }
    }

    /// The page that covers `pane`, if one shows.
    public func page(over pane: PaneRef) -> OpenPage? {
        pages.last { $0.session == SessionKey(pane) && $0.page.paneId == pane.paneId && !$0.page.hidden }
    }

    /// The hidden pages of `session` and its panes, oldest first.
    public func hidden(of session: SessionKey) -> [OpenPage] {
        pages.filter { $0.session == session && $0.page.hidden }
    }

    /// The page of the page session `session`, once its machine has handed it over.
    public func page(of session: SessionKey) -> OpenPage? {
        pages.last { $0.session == session && $0.page.isSession }
    }

    /// The page sessions of `machineId` that the core holds open, by id.
    public func held(of machineId: String) -> Set<String> {
        Set(sessions.filter { $0.key.machineId == machineId && $0.value.isHeld }.map(\.key.sessionId))
    }

    /// Opens the page session `session`, or opens it again after it failed; one held open stays as it is.
    public func open(_ session: SessionKey) {
        guard sessions[session]?.isHeld != true else {
            return
        }
        sessions[session] = .opening
        // a core that has stopped opens nothing
        try? connections.core.openPageSession(machineId: session.machineId, sessionId: session.sessionId)
    }

    /// Leaves the page session `session`, which stays on its machine.
    public func leave(_ session: SessionKey) {
        guard sessions.removeValue(forKey: session)?.isHeld == true else {
            return
        }
        try? connections.core.closePageSession(machineId: session.machineId, sessionId: session.sessionId)
    }

    /// Closes `page`, on its machine too; a page session is only left.
    public func close(_ page: OpenPage) {
        if page.page.isSession {
            leave(page.session)
        } else {
            try? connections.core.closePage(pageId: page.id)
        }
    }

    /// Hides `page`, which stays loaded, or shows it again.
    public func hide(_ page: OpenPage, _ isHidden: Bool) {
        try? connections.core.hidePage(pageId: page.id, hidden: isHidden)
    }

    /// Loads again what `page` shows.
    public func reload(_ page: OpenPage) {
        try? connections.core.reloadPage(pageId: page.id)
    }

    /// Tries the load of `page` that failed again: the address that the page did not get, or else what it shows.
    public func retry(_ page: OpenPage) {
        if page.browser?.retry() != true {
            reload(page)
        }
    }

    /// Goes a step back in `page`, or `forward`.
    public func navigate(_ page: OpenPage, forward: Bool) {
        try? connections.core.navigatePage(pageId: page.id, forward: forward)
    }

    /// Opens the search field of `page`, which shows a text file or a log.
    public func search(_ page: OpenPage) {
        try? connections.core.searchPage(pageId: page.id)
    }

    private func receive(_ event: MobileEvent) {
        switch event {
        case .pageOpened(let page, let setup):
            opened(page, setup)

        case .pageChanged(let page):
            changed(page)

        case .pageCommand(let pageId, let command):
            pages.first { $0.id == pageId }?.browser?.perform(command)

        case .pageClosed(let machineId, let sessionId, let pageId, let end):
            closed(pageId)
            // a session left here, or its machine's disconnect, is out of `sessions` already
            let session = SessionKey(machineId: machineId, sessionId: sessionId)
            if end == .takenBack, sessions[session]?.isHeld == true {
                sessions[session] = .gone
            }

        case .pageSession(let machineId, let sessionId, let state):
            // the core's word on a session left meanwhile changes nothing
            let session = SessionKey(machineId: machineId, sessionId: sessionId)
            if sessions[session] != nil {
                sessions[session] = PageSessionLife(state)
            }

        default:
            break
        }
    }

    private func opened(_ page: RemotePage, _ setup: PageSetup) {
        closed(page.id)
        let open = OpenPage(page)
        open.browser = browsers(
            page,
            setup,
            connections.core,
            { [weak open] address in
                open?.offer = address
            },
            { [weak self, weak open] in
                if let open {
                    self?.close(open)
                }
            }
        )
        pages.append(open)
    }

    private func changed(_ page: RemotePage) {
        guard let open = pages.first(where: { $0.id == page.id }) else {
            return
        }
        if open.page.background != page.background, let background = RGB(parsing: page.background) {
            open.browser?.wear(background)
        }
        open.page = page
    }

    private func closed(_ pageId: String) {
        guard let index = pages.firstIndex(where: { $0.id == pageId }) else {
            return
        }
        pages.remove(at: index).browser?.close()
    }

    private func disconnected(_ machineId: String) {
        sessions = sessions.filter { $0.key.machineId != machineId }
    }

    deinit {
        // nothing to release: the connections hold only weak references back
    }
}
