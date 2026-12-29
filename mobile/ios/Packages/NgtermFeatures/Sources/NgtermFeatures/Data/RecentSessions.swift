import Observation

/// How far back the machines' lists go: one choice for all of them, until the process ends.
@preconcurrency
@MainActor
@Observable
public final class RecentSessions {
    /// The choice.
    public var span = RecentSpan.all

    /// Every session, until the user chooses.
    public init() {
        // nothing chosen yet
    }

    deinit {
        // nothing to release
    }
}
