/// Why a pane can't be used as it is, and so what covers it (mobile/android's `PaneCover`).
public enum PaneCover: Equatable, Sendable {
    /// No screen yet: showing, or attaching again.
    case attaching
    /// Its session ended on its machine: the last screen stays under the ended panel.
    case ended
    /// The program exited with `code` or by `signal`: the session ended there.
    case exited(code: UInt32?, signal: String?)
    /// The pane could not be shown, for `reason` (the core's words).
    case failed(reason: String)
    /// Another client leads: its grid and keys are the other device's.
    case follower
    /// The link dropped, for `reason` (the transport's words, when known); the core attaches it again on its own. The
    /// last screen stays readable.
    case reconnecting(reason: String?)
    /// This device takes the lead: the pane attaches again claiming it.
    case taking

    /// What a tap anywhere on its veil does: take control of a follower's pane, or try an attaching one again now.
    public enum Tap: Equatable, Sendable {
        /// Try the pane again now, not waiting for its machine's next reconnect.
        case retryNow
        /// Take control of the pane.
        case takeLead
    }

    /// Whether it veils the pane from VoiceOver: all but the panels (``reconnecting(reason:)``, ``ended``), whose last
    /// screen stays readable.
    public var veils: Bool {
        !isPanel
    }

    /// Whether it is a panel along the pane's bottom over a light scrim rather than a veil.
    public var isPanel: Bool {
        switch self {
        case .ended, .reconnecting:
            true

        case .attaching, .exited, .failed, .follower, .taking:
            false
        }
    }

    /// Whether the pane's program is over: it takes no typing unless the core attaches the pane again.
    internal var isOver: Bool {
        switch self {
        case .ended, .exited:
            true

        case .attaching, .failed, .follower, .reconnecting, .taking:
            false
        }
    }

    /// What a tap anywhere on its veil does; `nil` when it does nothing, as while this device takes the lead.
    public var tap: Tap? {
        switch self {
        case .follower:
            .takeLead

        case .attaching:
            .retryNow

        case .ended, .exited, .failed, .reconnecting, .taking:
            nil
        }
    }

    /// What covers a pane: its show's `failure`, its session's end, no terminal yet (`hasTerminal` false), its attach's
    /// end or its panel, or its role's cover (attaching while this device is taking its lead, `isTaking`); `nil` when
    /// it is the user's to use.
    public static func of(_ live: PaneLive?, hasTerminal: Bool, failure: String?, isTaking: Bool = false) -> Self? {
        if let failure {
            return .failed(reason: failure)
        }
        if live?.notice == .ended || live?.end == .gone {
            return .ended
        }
        guard hasTerminal else {
            return isTaking ? .taking : .attaching
        }
        if case .reconnecting(let reason) = live?.notice {
            return .reconnecting(reason: reason)
        }
        switch live?.end {
        case .lost(let reason):
            return .reconnecting(reason: reason)

        case .exited(let code, let signal):
            return .exited(code: code, signal: signal)

        case .gone, nil:
            break
        }
        guard live?.isCovered == true else {
            return nil
        }
        if isTaking {
            return .taking
        }
        return live?.role == .follower ? .follower : .attaching
    }
}
