import NgtermCore
import NgtermTerminal
import Observation

/// One session view's session (mobile/android's `SessionViewModel`, for the session it shows): what it shows, its
/// panes and the one selected, Take control, Detach, Duplicate session and End session.
///
/// The selection lives in the app's ``SessionPanes``, so a new view of the session (another size class, a trip
/// elsewhere and back) finds the same pane. ``notice`` carries an End or a Duplicate that failed, for a banner.
@preconcurrency
@MainActor
@Observable
public final class SessionModel {
    /// An item of the session's More menu.
    public enum MenuItem: Hashable, Sendable {
        case compose
        case detach
        case duplicate
        case newWindow
        case chatView
        case end
    }

    /// The session.
    public let key: SessionKey
    /// Whether its End is under way.
    public private(set) var isEnding = false
    /// What the view should say in a banner, until it is dismissed.
    public private(set) var notice: String?
    /// The keyboard every pane of the session types through.
    @ObservationIgnored public let keyboard: TerminalKeyboard
    /// The draft open in the compose sheet.
    internal var composer: Composer?
    @ObservationIgnored internal let graph: AppGraph
    // a Duplicate opens its copy only while the view still shows, with no other session opened from it since it
    // began: otherwise the copy stays in the lists
    @ObservationIgnored private var isShowing = false
    @ObservationIgnored private var opens = 0

    /// What the view shows: the session live while attached, gone once its machine's listing has dropped it, and `nil`
    /// once it was let go some other way (a detach, a disconnect, its machine removing it for good).
    ///
    /// A session removed for good under the open compose sheet is gone until the sheet closes, so the user can copy the
    /// text.
    public var state: OpenSession? {
        guard !graph.live.ended.contains(key) else {
            return composer == nil ? nil : gone
        }
        if let session = graph.attachedSessions.session(key) {
            return .live(session, focused: focused(in: session))
        }
        let tree = graph.connections.trees[key.machineId]
        guard tree?.contains(where: { $0.id == key.sessionId }) == false else {
            return nil
        }
        return gone
    }

    private var gone: OpenSession {
        let last = graph.attachedSessions.lastSeen(key)
        let machine = graph.machines.machine(id: key.machineId)?.title
        return .gone(name: last?.name ?? key.sessionId, machine: last?.machine ?? machine ?? key.machineId)
    }

    /// The selected pane: the one every key goes to; `nil` before the layout arrives, or once the session is gone.
    public var focusedPane: String? {
        guard case .live(_, let focused) = state else {
            return nil
        }
        return focused
    }

    /// Whether the session shows its selected pane alone where the window could show the origin's split.
    public var isAlone: Bool {
        graph.panes.alone.contains(key)
    }

    /// Whether the session's panes running an agent show as a chat, and the way to set it for this session alone.
    public var chatView: ChatViewChoice {
        let chats = graph.chats
        let session = key
        return ChatViewChoice(
            isOn: chats.isChatView(session),
            noChatOn: chats.noChatOn(session),
            isOffered: chats.isChatViewOffered
        ) { isOn in
            chats.setChatView(session, on: isOn)
        }
    }

    /// Whether the session's Duplicate is under way.
    public var isDuplicating: Bool {
        graph.creates.underWay == Create(machineId: key.machineId, source: key.sessionId)
    }

    /// Whether the machine's listing says the session ended: it has no Duplicate session or Chat view, and it shows
    /// its server scratch while one runs.
    public var isEnded: Bool {
        graph.connections.trees[key.machineId]?.first { $0.id == key.sessionId }?.ended == true
    }

    /// Whether Duplicate takes a tap: not while the session's End or a create (a New session, a Duplicate) is under
    /// way, from any screen.
    public var canDuplicate: Bool {
        !isEnding && graph.creates.underWay == nil
    }

    /// The session `key` over `graph`, its panes typing through `keyboard` (by default one of its own, over the
    /// graph's ``AppGraph/hardwareKeyboard``).
    public init(graph: AppGraph, key: SessionKey, keyboard: TerminalKeyboard? = nil) {
        self.graph = graph
        self.key = key
        self.keyboard = keyboard ?? TerminalKeyboard(hardware: graph.hardwareKeyboard())
    }

    /// What the session's More menu offers, in order: Compose text while the selected pane shows a terminal
    /// (``canCompose``), Open in New Window only where the device has windows, and no Duplicate session or Chat view
    /// for a session that ended (``isEnded``), as its row menu.
    public func menu(hasWindows: Bool) -> [MenuItem] {
        let compose: [MenuItem] = canCompose ? [.compose] : []
        let window: [MenuItem] = hasWindows ? [.newWindow] : []
        if isEnded {
            return compose + [.detach] + window + [.end]
        }
        return compose + [.detach, .duplicate] + window + [.chatView, .end]
    }

    /// The panes of the session's layout, in its order, as the view places them, from what `session` says.
    public func spots(of session: AttachedSession) -> [PaneSpot] {
        let isTaking = graph.panes.isTakingLead(key)
        return (session.live.layout?.panes ?? []).map { paneId in
            let ref = PaneRef(machineId: key.machineId, sessionId: key.sessionId, paneId: paneId)
            let isChat = graph.chats.view(of: ref) == .chat
            return PaneSpot(
                ref: ref,
                shown: graph.panes.shown[ref],
                live: session.live.panes[paneId],
                failure: graph.panes.failures[ref],
                isChatView: isChat,
                chat: isChat ? graph.chats.chats[ref] : nil,
                isTakingLead: isTaking
            )
        }
    }

    /// Selects the pane `paneId`; whether the selection moved.
    @discardableResult
    public func select(_ paneId: String) -> Bool {
        guard case .live = state, focusedPane != paneId else {
            return false
        }
        graph.panes.select(paneId, of: key)
        return true
    }

    /// A tap on the `paneId` pane's tab; whether the panes' views change (the selection moved, the split came or went).
    ///
    /// It selects that pane, and where the window can show the origin's split (`isSplittable`) it toggles the selected
    /// pane alone (``PaneAlone/afterTap(isSplittable:isAlone:tapped:focused:)``).
    @discardableResult
    public func tapTab(_ paneId: String, isSplittable: Bool) -> Bool {
        let wasAlone = isAlone
        let next = PaneAlone.afterTap(
            isSplittable: isSplittable,
            isAlone: wasAlone,
            tapped: paneId,
            focused: focusedPane
        )
        if next != wasAlone {
            graph.panes.setAlone(next, of: key)
        }
        let moved = select(paneId)
        return moved || next != wasAlone
    }

    /// The pane after (or before) the selected one, wrapping around; `nil` with fewer than two.
    public func neighbor(forward: Bool) -> String? {
        guard case .live(let session, let focused) = state else {
            return nil
        }
        return (session.live.layout?.panes ?? []).cyclicNeighbor(of: focused, forward: forward)
    }

    /// The attached session after (or before) this one in the lists' order, wrapping around; `nil` with no other.
    public func neighborSession(forward: Bool) -> SessionKey? {
        graph.attachedSessions.neighbor(of: key, forward: forward)
    }

    /// Opens the attached session after (or before) this one through `open`; whether there was one.
    ///
    /// A Duplicate under way then opens nothing: the copy stays attached in the lists.
    @discardableResult
    public func moveSession(forward: Bool, then open: (SessionKey) -> Void) -> Bool {
        guard let next = neighborSession(forward: forward) else {
            return false
        }
        opens += 1
        open(next)
        return true
    }

    /// Shows the pane `spot` at `size`, as its view first has room for it.
    public func show(_ spot: PaneSpot, size: PaneSize) {
        graph.panes.show(spot.ref, size: size)
    }

    /// Tries the pane `spot` again at `size`, after it could not be shown.
    public func retry(_ spot: PaneSpot, size: PaneSize) {
        graph.panes.retry(spot.ref, size: size)
    }

    /// Tries the waiting pane `spot` again now: a tap on its reconnecting panel or its cover.
    public func retryNow(_ spot: PaneSpot) {
        graph.panes.retryNow(spot.ref)
    }

    /// Take control of the pane `spot`.
    public func takeLead(_ spot: PaneSpot) {
        graph.panes.takeLead(spot.ref)
    }

    /// How the pane `paneId` shows: `nil` without an agent, or with the session's chat view off (no switch then).
    public func view(of paneId: String) -> PaneView? {
        graph.chats.view(of: PaneRef(machineId: key.machineId, sessionId: key.sessionId, paneId: paneId))
    }

    /// Shows the pane `paneId` as `view`: its terminal held until its next conversation, or its chat again.
    public func pick(_ paneId: String, _ view: PaneView) {
        graph.chats.pick(PaneRef(machineId: key.machineId, sessionId: key.sessionId, paneId: paneId), view)
    }

    /// Shows the terminal of the pane `paneId` in its chat's place (the toolbar's switch, the chat's own actions).
    ///
    /// The terminal, laid out under the chat, takes the keyboard the chat's prompt field has before the view changes
    /// (``TerminalKeyboard/handOver(to:)``); one not shown yet takes it as it comes on.
    public func showTerminal(of paneId: String) {
        let pane = PaneRef(machineId: key.machineId, sessionId: key.sessionId, paneId: paneId)
        if let shown = graph.panes.shown[pane] {
            keyboard.handOver(to: shown.client)
        } else {
            keyboard.handOver()
        }
        graph.chats.pick(pane, .terminal)
    }

    /// Detaches the session: it goes on running there, and the view closes.
    public func detach() {
        graph.connections.detach(machineId: key.machineId, sessionId: key.sessionId)
    }

    /// Whether the view shows, as it appears and disappears.
    public func setShowing(_ isShowing: Bool) {
        self.isShowing = isShowing
    }

    /// Duplicates the session on its machine, then attaches the copy, takes its lead and opens it through `open`.
    ///
    /// A view gone meanwhile, or one that opened another session (``moveSession(forward:then:)``), opens nothing: the
    /// copy stays attached in the lists. A failure is the ``notice``; nothing begins while another create is under way.
    @discardableResult
    @preconcurrency
    public func duplicate(then open: @escaping @MainActor (SessionKey) -> Void) -> Task<Void, Never>? {
        let create = Create(machineId: key.machineId, source: key.sessionId)
        guard graph.creates.begin(create) else {
            return nil
        }
        let began = opens
        return Task {
            defer { graph.creates.end(create) }
            let connections = graph.connections
            do {
                let copy = try await connections.duplicateSession(machineId: key.machineId, sessionId: key.sessionId)
                try await connections.attachCreated(machineId: key.machineId, sessionId: copy.id)
                try Task.checkCancellation()
                guard isShowing, opens == began else {
                    return
                }
                let landed = SessionKey(machineId: key.machineId, sessionId: copy.id)
                graph.panes.claimLead(of: landed)
                open(landed)
            } catch let error as MobileError {
                notice = error.reason
            } catch {
                // the caller's task was cancelled: the core still duplicates it, and the listing shows the copy
            }
        }
    }

    /// Opens `sessionId`, which a session link tapped in a pane names, through `open`.
    ///
    /// The session is of the same machine, and is attached first when it is not.
    /// A view gone meanwhile, or one that opened another session, opens nothing: the session stays attached in the
    /// lists. A failure to attach is the ``notice``.
    @discardableResult
    @preconcurrency
    public func openLinked(
        _ sessionId: String,
        then open: @escaping @MainActor (SessionKey) -> Void
    ) -> Task<Void, Never> {
        let began = opens
        let linked = SessionKey(machineId: key.machineId, sessionId: sessionId)
        return Task {
            do {
                try await graph.connections.attach(machineId: linked.machineId, sessionId: linked.sessionId)
                try Task.checkCancellation()
                guard isShowing, opens == began else {
                    return
                }
                opens += 1
                open(linked)
            } catch let error as MobileError {
                notice = error.reason
            } catch {
                // the caller's task was cancelled: an attach that went on shows in the lists
            }
        }
    }

    /// Ends the session on its machine, with no undo (the view confirms first); whether it ended.
    ///
    /// A failure is the ``notice``.
    @discardableResult
    public func end() async -> Bool {
        guard !isEnding else {
            return false
        }
        isEnding = true
        defer { isEnding = false }
        do {
            try await graph.connections.endSession(machineId: key.machineId, sessionId: key.sessionId)
            return true
        } catch let error as MobileError {
            notice = error.reason
        } catch {
            // the caller's task was cancelled: the End goes on, and the listing shows its outcome
        }
        return false
    }

    /// The ``notice`` was dismissed.
    public func dismissNotice() {
        notice = nil
    }

    // the selected pane: the one picked last while the layout still has it, else the layout's primary
    private func focused(in session: AttachedSession) -> String? {
        guard let layout = session.live.layout else {
            return nil
        }
        if let picked = graph.panes.focus[key], layout.panes.contains(picked) {
            return picked
        }
        return layout.primary
    }

    deinit {
        // nothing to release
    }
}
