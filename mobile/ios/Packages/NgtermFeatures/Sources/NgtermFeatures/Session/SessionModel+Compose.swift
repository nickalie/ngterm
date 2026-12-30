import NgtermCore

extension SessionModel {
    /// Whether the More menu offers Compose text: while the selected pane shows its terminal.
    public var canCompose: Bool {
        focusedPane.map { view(of: $0) != .chat } ?? false
    }

    // what the open draft goes into: its pane's terminal, while the user may type there
    private var composedTerminal: (any PaneClient)? {
        guard case .live(let session, _) = state, let spot = composedSpot(in: session) else {
            return nil
        }
        guard !spot.isChatView, spot.cover == nil else {
            return nil
        }
        return spot.shown?.client
    }

    /// The session's name, as the compose sheet says it.
    internal var name: String {
        switch state {
        case .gone(let name, _):
            name

        case .live(let session, _):
            session.name

        case nil:
            graph.attachedSessions.lastSeen(key)?.name ?? key.sessionId
        }
    }

    /// Why the open draft can't go into its terminal now, if it can't.
    internal var composeBlock: ComposeBlock? {
        guard let composer else {
            return nil
        }
        switch state {
        case .gone:
            return .closed

        case .live(let session, .some(let focused)):
            guard let spot = composedSpot(in: session), spot.cover?.isOver != true else {
                return .closed
            }
            guard focused == composer.pane.paneId else {
                return .otherPane
            }
            return composedTerminal == nil ? .paused : nil

        case .live, nil:
            return .paused
        }
    }

    // the open draft's pane as the view places it, while its session's layout has it
    private func composedSpot(in session: AttachedSession) -> PaneSpot? {
        spots(of: session).first { $0.ref == composer?.pane }
    }

    /// Opens the selected pane's draft in the compose sheet, as it was left.
    public func compose() {
        guard canCompose, let paneId = focusedPane else {
            return
        }
        let pane = PaneRef(machineId: key.machineId, sessionId: key.sessionId, paneId: paneId)
        composer = Composer(pane: pane, drafts: graph.drafts)
    }

    /// Closes the compose sheet; its draft waits for the next ``compose()`` on its pane.
    internal func closeCompose() {
        composer = nil
    }

    /// The sheet's Cancel: the draft is given up.
    internal func cancelCompose() {
        composer?.drop()
        composer = nil
    }

    /// The sheet's Insert: the draft goes into its terminal with no Enter after it, and the sheet closes.
    ///
    /// A sticky modifier armed once lets go, as after any paste. While something blocks the draft, which may start as
    /// the user is asked about it, the draft stays.
    internal func insertDraft(allowUnsafe: Bool) {
        guard composeBlock == nil else {
            composer?.refuse()
            return
        }
        guard let composer, composer.insert(into: composedTerminal, allowUnsafe: allowUnsafe) else {
            return
        }
        keyboard.pasted()
        self.composer = nil
    }
}
