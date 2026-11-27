import NgtermCore
import Observation

/// A machine's sessions (mobile/android's `SessionsViewModel`): its listing with each session's status and whether
/// this app has it attached, refreshing it, New session (named or not), Duplicate session, Rename session, End session,
/// attaching and detaching.
///
/// The New session and Rename session sheets' state lives here, so a size change keeps a create or a rename under
/// way. ``notice`` carries what the
/// list can't show, for a banner.
@preconcurrency
@MainActor
@Observable
public final class SessionsModel {
    /// The machine's id in the app's store.
    public let machineId: String
    /// Whether a refresh is under way.
    public private(set) var isRefreshing = false
    /// The sessions whose End is under way, by id.
    public private(set) var ending: Set<String> = []
    /// Whether a one-tap New session is under way.
    public private(set) var isCreating = false
    /// Whether a create (a New session, a Duplicate) is under way on this device, from any screen: none takes another.
    public var isCreateUnderWay: Bool {
        graph.creates.underWay != nil
    }
    /// The New session sheet, or `nil` while it is closed.
    public private(set) var newSession: NewSessionState?
    /// The Rename session sheet, or `nil` while it is closed.
    public private(set) var renaming: RenameState?
    /// What the screen should say in a banner, until it is dismissed.
    public internal(set) var notice: String?
    @ObservationIgnored private let graph: AppGraph
    @ObservationIgnored private let windows: SessionWindows
    // which opening of the New session sheet is showing: a create answers only the sheet it began in
    @ObservationIgnored private var sheet = 0
    // which opening of the Rename session sheet is showing: a rename answers only the sheet it began in
    @ObservationIgnored private var renameSheet = 0
    @ObservationIgnored private var isOpened = false
    // a create lands only on a screen still showing, with nothing else opened since it began: it takes the lead
    @ObservationIgnored private var isShowing = false
    @ObservationIgnored private var opens = 0

    /// What the screen knows of the machine; `nil` once it is no longer saved (removed while its screen was open).
    public var state: MachineSessions? {
        guard let machine = graph.machines.machine(id: machineId) else {
            return nil
        }
        let connections = graph.connections
        let listing = connections.trees[machineId]
        let create = graph.creates.underWay
        return MachineSessions(
            machine: machine,
            link: connections.link(of: machineId),
            isListed: listing != nil,
            sessions: listing ?? [],
            failure: connections.treeFailures[machineId],
            attached: connections.attached[machineId] ?? [],
            isOffline: !graph.network.isOnline,
            isRefreshing: isRefreshing,
            ending: ending,
            peer: connections.peers[machineId],
            sessionPeers: Dictionary(
                uniqueKeysWithValues: connections.sessionPeers.compactMap { key, peer in
                    key.machineId == machineId ? (key.sessionId, peer) : nil
                }
            ),
            duplicating: create?.machineId == machineId ? create?.source : nil,
            isCreating: create != nil,
            hint: connections.hints[machineId],
            catalog: connections.catalogs[machineId]
        )
    }

    /// The sessions of the machine `machineId` over `graph`, whose sessions every window shows as `windows` says.
    public init(graph: AppGraph, machineId: String, windows: SessionWindows) {
        self.graph = graph
        self.machineId = machineId
        self.windows = windows
    }

    /// The screen opened: the machine is listed afresh when it is connected, once per model.
    ///
    /// One that connects or reconnects while the screen is open is listed by ``Connections`` then.
    @discardableResult
    public func opened() -> Task<Void, Never>? {
        guard !isOpened else {
            return nil
        }
        isOpened = true
        guard graph.connections.link(of: machineId) == .connected else {
            return nil
        }
        return Task {
            await graph.connections.listSessions(machineId: machineId)
        }
    }

    /// Whether the screen shows, as it appears and disappears.
    public func setShowing(_ isShowing: Bool) {
        self.isShowing = isShowing
    }

    /// The window shows `sessionId` now (`nil`: none); a session opened there keeps a create under way from taking its
    /// place.
    public func windowShows(_ sessionId: String?) {
        if sessionId != nil {
            opens += 1
        }
    }

    /// Lists the sessions again (pull to refresh, or Retry after a failed listing); one under way already is enough.
    public func refresh() async {
        guard !isRefreshing else {
            return
        }
        isRefreshing = true
        defer { isRefreshing = false }
        await graph.connections.listSessions(machineId: machineId)
    }

    /// Connects the machine, or retries it now.
    public func connect() {
        if let machine = graph.machines.machine(id: machineId) {
            graph.connections.connect(machine.core)
        }
    }

    /// Opens the New session sheet.
    public func openNewSession() {
        guard newSession == nil else {
            return
        }
        sheet += 1
        newSession = NewSessionState()
    }

    /// Closes the New session sheet; a create under way goes on, its session shows in the list and its failure in
    /// ``notice``, and a sheet opened after it is not its.
    public func closeNewSession() {
        sheet += 1
        newSession = nil
    }

    /// Creates a session the machine names and attaches it, then leads and opens it unless its screen was left or
    /// another session opened meanwhile; a failure goes to ``notice``.
    @discardableResult
    @preconcurrency
    public func createAndOpen(then onOpen: @escaping @MainActor (String) -> Void) -> Task<Void, Never>? {
        let create = Create(machineId: machineId)
        guard !isCreating, newSession?.isRunning != true, graph.creates.begin(create) else {
            return nil
        }
        isCreating = true
        let began = opens
        return Task {
            defer {
                isCreating = false
                graph.creates.end(create)
            }
            let session: RemoteSession
            do {
                session = try await graph.connections.createSession(machineId: machineId, name: "")
            } catch let error as MobileError {
                notice = error.reason
                return
            } catch {
                // cancelled: the core still creates it, and the listing shows it
                return
            }
            await land(session.id, if: { isWanted(began) }, then: onOpen)
        }
    }

    /// Creates a session named `name` from the sheet and lands in it as ``createAndOpen(then:)`` does; after a Cancel
    /// it is only listed, and a failure stays in the sheet, or goes to ``notice`` once the sheet is closed.
    @discardableResult
    @preconcurrency
    public func create(name: String, then onOpen: @escaping @MainActor (String) -> Void) -> Task<Void, Never>? {
        let create = Create(machineId: machineId)
        guard newSession?.isRunning != true, !isCreating, graph.creates.begin(create) else {
            return nil
        }
        let mine = sheet
        let began = opens
        newSession = NewSessionState(isRunning: true)
        return Task {
            defer { graph.creates.end(create) }
            // Cancel while it ran: the user chose not to land in it
            guard let session = await createInSheet(name: name, sheet: mine), sheet == mine else {
                return
            }
            // dismissed before navigating, not under it
            let landed = await land(
                session.id,
                if: { sheet == mine && isWanted(began) },
                then: { sessionId in
                    newSession = nil
                    onOpen(sessionId)
                }
            )
            let isAttached = graph.connections.attached[machineId]?.contains(session.id) == true
            if !landed, sheet != mine, isAttached, !isOpening(session.id) {
                // cancelled during the attach: left as a Cancel before it would be, listed only
                graph.connections.detach(machineId: machineId, sessionId: session.id)
            }
            if sheet == mine {
                newSession = nil
            }
        }
    }

    /// Duplicates the session `sessionId` there and lands in the copy as ``createAndOpen(then:)`` does.
    ///
    /// The copy takes the lead and opens unless its screen was left or another session opened meanwhile, and stays
    /// attached in the list otherwise; a failure goes to ``notice``. Nothing begins while another create is under way.
    @discardableResult
    @preconcurrency
    public func duplicate(
        sessionId: String,
        then onOpen: @escaping @MainActor (String) -> Void
    ) -> Task<Void, Never>? {
        let create = Create(machineId: machineId, source: sessionId)
        guard graph.creates.begin(create) else {
            return nil
        }
        let began = opens
        return Task {
            defer { graph.creates.end(create) }
            let copy: RemoteSession
            do {
                copy = try await graph.connections.duplicateSession(machineId: machineId, sessionId: sessionId)
            } catch let error as MobileError {
                notice = error.reason
                return
            } catch {
                // cancelled: the core still duplicates it, and the listing shows the copy
                return
            }
            await land(copy.id, if: { isWanted(began) }, then: onOpen)
        }
    }

    private func isWanted(_ began: Int) -> Bool {
        isShowing && opens == began
    }

    // any window shows it, or a tap anywhere is attaching it to open it
    private func isOpening(_ sessionId: String) -> Bool {
        windows.isShown(SessionWindowID(machineID: machineId, sessionID: sessionId))
            || graph.connections.isAttaching(SessionKey(machineId: machineId, sessionId: sessionId))
    }

    private func createInSheet(name: String, sheet mine: Int) async -> RemoteSession? {
        do {
            return try await graph.connections.createSession(machineId: machineId, name: name)
        } catch let error as MobileError {
            // a sheet closed meanwhile has no one to tell: the failure goes to the banner
            if sheet == mine {
                newSession = NewSessionState(failure: error.reason)
            } else {
                notice = error.reason
            }
        } catch {
            // the task was cancelled: the core still creates it, and its listing shows it
            if sheet == mine {
                newSession = NewSessionState()
            }
        }
        return nil
    }

    @discardableResult
    private func land(
        _ sessionId: String,
        if isWanted: () -> Bool,
        then onOpen: @MainActor (String) -> Void
    ) async -> Bool {
        let connections = graph.connections
        do {
            try await connections.attachCreated(machineId: machineId, sessionId: sessionId)
            try Task.checkCancellation()
        } catch let error as MobileError {
            notice = error.reason
            return false
        } catch {
            return false
        }
        guard isWanted() else {
            return false
        }
        graph.panes.claimLead(of: SessionKey(machineId: machineId, sessionId: sessionId))
        onOpen(sessionId)
        return true
    }

    /// Ends the session `sessionId` there, with no undo (the screen confirms first).
    @discardableResult
    public func end(sessionId: String) -> Task<Void, Never>? {
        guard !ending.contains(sessionId) else {
            return nil
        }
        ending.insert(sessionId)
        return Task {
            defer { ending.remove(sessionId) }
            do {
                try await graph.connections.endSession(machineId: machineId, sessionId: sessionId)
            } catch let error as MobileError {
                notice = error.reason
            } catch {
                // the task was cancelled: the core still ends it, and its listing shows it gone
            }
        }
    }

    /// Attaches the session `sessionId`, then runs `onAttached`, which opens it and says where.
    @discardableResult
    @preconcurrency
    public func attach(
        sessionId: String,
        then onAttached: @escaping @MainActor () -> SessionPlacement
    ) -> Task<Void, Never> {
        Task {
            do {
                try await graph.connections.attach(machineId: machineId, sessionId: sessionId)
                if onAttached() != .ownWindow {
                    // now, not at the view's next update: a create resuming before it would take its place
                    windowShows(sessionId)
                }
            } catch let error as MobileError {
                notice = error.reason
            } catch {
                // the task was cancelled: nothing opens
            }
        }
    }

    /// Whether the panes of `sessionId` running an agent show as a chat, and the way to set it for that session alone.
    public func chatView(sessionId: String) -> ChatViewChoice {
        let key = SessionKey(machineId: machineId, sessionId: sessionId)
        let chats = graph.chats
        return ChatViewChoice(isOn: chats.isChatView(key), noChatOn: chats.noChatOn(key)) { isOn in
            chats.setChatView(key, on: isOn)
        }
    }

    /// Detaches the session `sessionId`: it goes on running there.
    public func detach(sessionId: String) {
        graph.connections.detach(machineId: machineId, sessionId: sessionId)
    }

    /// The ``notice`` has been read.
    public func dismissNotice() {
        notice = nil
    }

    deinit {
        // nothing to release: the graph outlives the screen
    }
}

// Rename session: its sheet, and the rename it runs.
extension SessionsModel {
    /// Opens the Rename session sheet for the session `sessionId`, now named `name`.
    public func openRename(sessionId: String, name: String) {
        renameSheet += 1
        renaming = RenameState(sessionId: sessionId, name: name)
    }

    /// Closes the Rename session sheet; a rename under way goes on, its new name shows in the list and its failure in
    /// ``notice``, and a sheet opened after it is not its.
    public func closeRename() {
        renameSheet += 1
        renaming = nil
    }

    /// Renames the sheet's session to `name`: the sheet closes once the machine has taken it, and a failure stays in
    /// the sheet, or goes to ``notice`` once the sheet is closed.
    @discardableResult
    public func rename(to name: String) -> Task<Void, Never>? {
        guard let open = renaming, open.takesRename(name) else {
            return nil
        }
        let mine = renameSheet
        renaming = RenameState(sessionId: open.sessionId, name: open.name, isRunning: true)
        return Task {
            do {
                try await graph.connections.renameSession(machineId: machineId, sessionId: open.sessionId, name: name)
                if renameSheet == mine {
                    renaming = nil
                }
            } catch let error as MobileError {
                // a sheet closed meanwhile has no one to tell: the failure goes to the banner
                if renameSheet == mine {
                    renaming = RenameState(sessionId: open.sessionId, name: open.name, failure: error.reason)
                } else {
                    notice = error.reason
                }
            } catch {
                // the task was cancelled: the core still renames it, and its listing shows the new name
                if renameSheet == mine {
                    renaming = RenameState(sessionId: open.sessionId, name: open.name)
                }
            }
        }
    }
}
