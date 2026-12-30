/// What a machine's list says when the recent choice leaves no session in it, alone or together with the search.
public struct NoneRecent: Hashable, Sendable {
    /// The choice, never all sessions.
    public let recent: RecentSpan
    /// Whether the machine says when its sessions changed, as far as it has told.
    public let isTimed: Bool
    /// What the search looks for, trimmed; empty with no search.
    public let query: String

    /// Whether a search is on.
    internal var isSearch: Bool {
        !query.isEmpty
    }

    /// What is missing.
    internal var title: String {
        isSearch
            ? String(localized: "No recent session matches “\(query)”")
            : String(localized: "Nothing recent")
    }

    /// Which sessions the choice leaves in the list, as the machine can tell them.
    internal var message: String {
        switch (isSearch, isTimed) {
        case (false, true):
            String(localized: "No session is busy, waits for you or changed in this time: \(recent.label).")

        case (false, false):
            String(
                localized: """
                    No session is busy or waits for you. This machine doesn't say when its sessions changed.
                    """
            )

        case (true, true):
            String(
                localized: """
                    The search covers only the sessions that are busy, wait for you or changed in this time: \
                    \(recent.label).
                    """
            )

        case (true, false):
            String(
                localized: """
                    The search covers only the sessions that are busy or wait for you. This machine doesn't say when \
                    its sessions changed.
                    """
            )
        }
    }
}
