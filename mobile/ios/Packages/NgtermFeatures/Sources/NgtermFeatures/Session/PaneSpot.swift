import NgtermCore

/// One pane of a session as the session view places it (mobile/android's `PaneSpot`): which pane, its terminal once
/// it is shown, what its events say, and why it could not be shown; whether it shows as a chat, with its chat once
/// that is open.
@preconcurrency
@MainActor
public struct PaneSpot {
    /// Which pane.
    public let ref: PaneRef
    /// Its terminal, once it is shown.
    public let shown: ShownPane?
    /// What its events say.
    public let live: PaneLive?
    /// Why it could not be shown (the core's words).
    public let failure: String?
    /// Whether it shows as a chat.
    public let isChatView: Bool
    /// Its chat, once open.
    public let chat: ChatModel?
    /// Whether this device is taking its session's lead.
    public let isTakingLead: Bool

    /// The pane's id in its session.
    public var id: String {
        ref.paneId
    }

    /// What covers it, if anything: a chat only a failed show's, since reading a chat never takes control.
    public var cover: PaneCover? {
        guard isChatView else {
            return terminalCover
        }
        if case .failed = terminalCover {
            return terminalCover
        }
        return nil
    }

    /// Why a composed text can't go into its terminal now, if it can't, as its state and what is on the screen say.
    internal var composeBlock: ComposeBlock? {
        switch terminalCover {
        case .ended, .exited:
            .closed

        case .failed:
            // it covers the chat too
            .paused

        case .attaching, .follower, .reconnecting, .taking:
            isChatView ? .chat : .paused

        case nil:
            isChatView ? .chat : nil
        }
    }

    // what covers its terminal, if anything, also while its chat shows in the terminal's place
    private var terminalCover: PaneCover? {
        PaneCover.of(live, hasTerminal: shown != nil, failure: failure, isTaking: isTakingLead)
    }

    /// The pane `ref`, `shown` or not yet, with its `live` state and its show's `failure`; in chat view
    /// (`isChatView`) with its `chat` once open; `isTakingLead` while this device is taking its session's lead.
    public init(
        ref: PaneRef,
        shown: ShownPane?,
        live: PaneLive?,
        failure: String?,
        isChatView: Bool = false,
        chat: ChatModel? = nil,
        isTakingLead: Bool = false
    ) {
        self.ref = ref
        self.shown = shown
        self.live = live
        self.failure = failure
        self.isChatView = isChatView
        self.chat = chat
        self.isTakingLead = isTakingLead
    }
}
