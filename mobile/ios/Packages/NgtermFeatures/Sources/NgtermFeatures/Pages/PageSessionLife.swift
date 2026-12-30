import NgtermCore

/// How a page session that the user opened stands.
public enum PageSessionLife: Hashable, Sendable {
    /// The machine refused the page, for the reason: the user may open it again.
    case failed(reason: String)
    /// It ended on its machine.
    case gone
    /// Its page shows.
    case live
    /// The machine has not handed the page over yet.
    case opening
    /// The machine, or the page's connection, went; the core tries again by itself.
    case reconnecting

    /// Whether the core holds the session open.
    public var isHeld: Bool {
        switch self {
        case .failed, .gone:
            false

        case .live, .opening, .reconnecting:
            true
        }
    }

    internal init(_ state: PageSessionState) {
        self =
            switch state {
            case .failed(let reason):
                .failed(reason: reason)

            case .live:
                .live

            case .opening:
                .opening

            case .reconnecting:
                .reconnecting
            }
    }
}
