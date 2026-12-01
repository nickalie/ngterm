/// What a machine's sessions screen shows while the machine is connected, from the first listing's reading on: the
/// sessions, and the panel over them that says what is under way or that there are none.
///
/// The list stays in place under the panel, so the screen keeps one scroll view from the reading to the sessions (and
/// between none and some): a scroll view put in its place builds the toolbar's items again, and a long press on New
/// session then loses its menu.
internal struct SessionsListing {
    /// What shows over the list instead of its rows.
    internal enum Panel: Equatable {
        /// The first listing is on its way.
        case reading
        /// A New session runs on a machine with no sessions.
        case creating
        /// No sessions; `failure` is why the last refresh failed, if it did.
        case empty(failure: String?)
    }

    /// The sessions this app has attached, by family.
    internal let attached: [SessionLine]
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
            self.init(attached: [], others: [], failure: nil, panel: .reading)

        case .empty(let failure):
            self.init(attached: [], others: [], failure: nil, panel: isCreating ? .creating : .empty(failure: failure))

        case .sessions(let attached, let others, let failure):
            self.init(attached: attached, others: others, failure: failure, panel: nil)

        default:
            return nil
        }
    }

    private init(attached: [SessionLine], others: [SessionLine], failure: String?, panel: Panel?) {
        self.attached = attached
        self.others = others
        self.failure = failure
        self.panel = panel
    }
}
