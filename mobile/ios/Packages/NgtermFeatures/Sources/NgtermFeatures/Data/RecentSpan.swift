import Foundation

/// How far back a machine's list goes: every session, or those busy, waiting or changed in the last minutes
/// (mobile/android's `RecentSpan`).
///
/// Its raw value is the minutes.
public enum RecentSpan: Int64, Hashable, Sendable, Identifiable {
    case all = 0
    case fifteenMinutes = 15
    case fiveMinutes = 5
    case hour = 60

    /// Every span, as the choice lists them: from all sessions, then from the shortest.
    public static let choices: [Self] = [.all, .fiveMinutes, .fifteenMinutes, .hour]

    private static let millisecondsPerMinute: Int64 = 60_000

    /// The span itself.
    public var id: Self {
        self
    }

    /// The words of the choice.
    public var label: String {
        switch self {
        case .all:
            String(localized: "All sessions")

        case .fiveMinutes:
            String(localized: "Last 5 minutes")

        case .fifteenMinutes:
            String(localized: "Last 15 minutes")

        case .hour:
            String(localized: "Last hour")
        }
    }

    /// The time a session must have changed at or after, seen at `now`, in milliseconds since the epoch; `nil` for
    /// every session.
    public func since(_ now: Date) -> Int64? {
        self == .all ? nil : now.epochMilliseconds - rawValue * Self.millisecondsPerMinute
    }
}
