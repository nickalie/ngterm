/// What a machine's sessions screen shows while the machine is connected, from the first listing's reading on: the
/// sessions, and the panel over them that says what is under way, that there are none, that the search finds none, that
/// none is recent, or why the first listing failed.
///
/// The list stays in place under the panel, so its scroll view keeps its identity from the reading or a failed first
/// listing to the sessions (and between none and some): a scroll view put in its place builds the toolbar's items
/// again, and a long press on New session then loses its menu.
internal struct SessionsListing {
    /// What shows over the list instead of its rows.
    internal enum Panel: Equatable {
        /// The first listing is on its way.
        case reading
        /// A New session runs on a machine with no sessions.
        case creating
        /// No sessions; `failure` is why the last refresh failed, if it did.
        case empty(failure: String?)
        /// The first listing failed (`.listFailed` or `.missingCli`); Retry lists again.
        case problem(SessionsBody)
        /// The search for `query` finds no session among those of `recent`.
        case noMatch(query: String, recent: RecentSpan)
        /// No session is busy, waits or changed within `recent`; `failure` is why the last refresh failed, if it did.
        case noneRecent(recent: RecentSpan, isTimed: Bool, failure: String?)
    }

    /// The sessions this app has attached, by family.
    internal let attached: [SessionLine]
    /// The top-level sessions not attached (in no workspace), by family.
    internal let topLevel: [SessionLine]
    /// The other sessions, by family.
    internal let others: [SessionLine]
    /// Why the last refresh failed, if it did, while the sessions show.
    internal let failure: String?
    /// What shows over the list, if anything.
    internal let panel: Panel?

    /// What `body` shows over the list, while a New session `isCreating`; `nil` for a body the list isn't under.
    internal init?(_ body: SessionsBody, isCreating: Bool) {
        switch body {
        case .reading:
            self.init(attached: [], topLevel: [], others: [], failure: nil, panel: .reading)

        case .listFailed, .missingCli:
            self.init(attached: [], topLevel: [], others: [], failure: nil, panel: .problem(body))

        case .empty(let failure):
            let shown: Panel = isCreating ? .creating : .empty(failure: failure)
            self.init(attached: [], topLevel: [], others: [], failure: nil, panel: shown)

        case .noMatch(let query, let recent, let failure):
            let shown = Panel.noMatch(query: query, recent: recent)
            self.init(attached: [], topLevel: [], others: [], failure: failure, panel: shown)

        case .noneRecent(let recent, let isTimed, let failure):
            let shown = Panel.noneRecent(recent: recent, isTimed: isTimed, failure: failure)
            self.init(attached: [], topLevel: [], others: [], failure: nil, panel: shown)

        case .sessions(let attached, let topLevel, let others, let failure):
            self.init(attached: attached, topLevel: topLevel, others: others, failure: failure, panel: nil)

        default:
            return nil
        }
    }

    private init(
        attached: [SessionLine],
        topLevel: [SessionLine],
        others: [SessionLine],
        failure: String?,
        panel: Panel?
    ) {
        self.attached = attached
        self.topLevel = topLevel
        self.others = others
        self.failure = failure
        self.panel = panel
    }
}
