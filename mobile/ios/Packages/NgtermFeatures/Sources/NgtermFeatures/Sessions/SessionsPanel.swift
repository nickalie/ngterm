import NgtermDesign
import SwiftUI

/// What shows over a machine's list in place of its rows (``SessionsListing/Panel``), on the ground the list would
/// have: what is under way, that there are no sessions, none found or none recent, or why the listing failed.
internal struct SessionsPanel: View {
    internal let panel: SessionsListing.Panel
    internal let machine: String
    internal let isCreateUnderWay: Bool
    internal let actions: SessionsProblem.Actions
    internal let onCreate: @MainActor () -> Void
    internal let onShowAll: @MainActor () -> Void
    /// What is said over a panel that leaves the list usable, with why the last refresh failed.
    internal let banners: @MainActor (String?) -> SessionsBanners

    internal var body: some View {
        switch panel {
        case .reading:
            StatePanel.loading(String(localized: "Reading the sessions on \(machine)"))
                .background(Color(uiColor: .systemBackground))

        case .creating:
            StatePanel.loading(String(localized: "Creating a session on \(machine)"))
                .background(Color(uiColor: .systemBackground))

        case .empty(let failure):
            under(banners(failure)) {
                empty
            }

        case .problem(let problem):
            SessionsProblem(machine: machine, problem: problem, actions: actions)
                .background(Color(uiColor: .systemBackground))

        case .noneRecent(let recent, let isTimed, let failure):
            under(banners(failure)) {
                noneRecent(recent, isTimed: isTimed)
            }
            .accessibilityIdentifier("sessions-none-recent")

        case .noMatch(let query, let recent):
            noMatch(query.trimmingCharacters(in: .whitespaces), recent: recent)
                .background(Color(uiColor: .systemGroupedBackground))
                .accessibilityIdentifier("sessions-no-match")
        }
    }

    // no sessions: the invitation to start one
    private var empty: some View {
        StatePanel.empty(
            systemImage: "terminal",
            title: String(localized: "No sessions on \(machine)"),
            message: String(localized: "Start one here. It runs on \(machine) and keeps running when you leave."),
            action: RowAction(
                String(localized: "New session"),
                isEnabled: !isCreateUnderWay,
                perform: onCreate
            )
        )
    }

    // nothing recent: how far back the list goes, and the way back to the whole list
    private func noneRecent(_ recent: RecentSpan, isTimed: Bool) -> some View {
        StatePanel.empty(
            systemImage: "clock",
            title: String(localized: "Nothing recent"),
            message: isTimed
                ? String(localized: "No session is busy, waits for you or changed in this time: \(recent.label).")
                : String(
                    localized: """
                        No session is busy or waits for you. This machine doesn't say when its sessions changed.
                        """
                ),
            action: RowAction(RecentSpan.all.label, perform: onShowAll)
        )
    }

    // none found: the system's words, or that the search left out what isn't recent, and the way to search it all
    @ViewBuilder
    private func noMatch(_ query: String, recent: RecentSpan) -> some View {
        if recent == .all {
            ContentUnavailableView.search(text: query)
        } else {
            StatePanel.empty(
                systemImage: "magnifyingglass",
                title: String(localized: "No recent session matches “\(query)”"),
                message: String(localized: "The search covers only the sessions of this time: \(recent.label)."),
                action: RowAction(RecentSpan.all.label, perform: onShowAll)
            )
        }
    }

    // on the list's ground, under what the banners say
    private func under(_ banners: SessionsBanners, @ViewBuilder content: () -> some View) -> some View {
        content()
            .background(Color(uiColor: .systemGroupedBackground))
            .safeAreaInset(edge: .top) {
                if banners.isShown {
                    banners
                        .padding(.horizontal, Spacing.large)
                }
            }
    }
}
