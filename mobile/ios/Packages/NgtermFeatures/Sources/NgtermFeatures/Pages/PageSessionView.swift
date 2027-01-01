import NgtermCore
import NgtermDesign
import SwiftUI

/// A page session, which has no terminal: its page over the whole view.
///
/// The page comes from the machine first. When its connection goes, the page stays as it is and says so until the core
/// has it back. A machine that refuses it says why, with **Retry**, and one that ended says so. The bar's Close leaves
/// the session, which stays on its machine; the view then asks its window to close it.
internal struct PageSessionView: View {
    internal let graph: AppGraph
    internal let key: SessionKey
    internal let actions: SessionActions

    internal var body: some View {
        content
            .navigationTitle(name)
            .navigationBarTitleDisplayMode(.inline)
    }

    @ViewBuilder private var content: some View {
        switch graph.pages.sessions[key] {
        case .live, .opening, .reconnecting:
            if let page = graph.pages.page(of: key) {
                PageCover(
                    shown: page,
                    pages: graph.pages,
                    reconnecting: graph.pages.sessions[key] == .reconnecting ? machine : nil
                )
            } else {
                StatePanel.loading(
                    String(localized: "Opening \(name)"),
                    message: String(localized: "Reading this page from \(machine).")
                )
            }

        case .failed(let reason):
            StatePanel.error(
                String(localized: "\(name) couldn't be opened"),
                message: Sentence.of(reason),
                action: RowAction(String(localized: "Retry")) {
                    graph.pages.open(key)
                },
                secondaryAction: RowAction(String(localized: "Close"), perform: leave)
            )

        case .gone:
            StatePanel(
                title: String(localized: "\(name) is gone"),
                systemImage: "doc.richtext",
                message: String(localized: "It ended on \(machine), so there is nothing left to show."),
                action: RowAction(String(localized: "Close"), perform: leave)
            )

        case nil:
            Color.clear
                .onAppear {
                    actions.close()
                }
        }
    }

    private var name: String {
        listing?.name ?? graph.pages.page(of: key)?.page.name ?? graph.attachedSessions.lastSeen(key)?.name
            ?? String(localized: "Page")
    }

    private var machine: String {
        graph.machines.machine(id: key.machineId)?.title ?? key.machineId
    }

    private var listing: RemoteSession? {
        graph.connections.trees[key.machineId]?.first { $0.id == key.sessionId }
    }

    private func leave() {
        graph.pages.leave(key)
    }
}
